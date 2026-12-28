//! Conversations on the hand-written fixtures.
use std::time::Duration;

use conversation_events::{RunFinished, RunStarted};
use hegel::TestCase;

use super::conversation::Tuning;
use super::property_tests::{follow, fresh, same, Draws, Model};
use super::tests::outline;
use super::*;
use crate::testkit::{self as generate, Choose};

pub(crate) const CONVERSATION: &[u8] = include_bytes!("fixtures/conversation.jsonl");

/// Opened and backfilled to the start.
pub(crate) fn whole(jsonl: &[u8]) -> RichText {
    let mut rich = RichText::open_conversation(jsonl);
    while rich.backfill(Duration::from_secs(1), || Duration::ZERO) > 0 {}
    rich
}

#[test]
fn the_fixture_ingests_every_kind_of_item() {
    insta::assert_snapshot!("conversation", outline(whole(CONVERSATION).doc()));
}

/// The tree as content and child lists, without versions: what two ways of
/// ingesting the same file must agree on.
fn canon(doc: &Tree) -> Vec<(NodeContent, Vec<Key>)> {
    doc.preorder()
        .into_iter()
        .map(|id| {
            let mut content = doc.content(id);
            content.version = 0;
            (content, doc.children(id).map(|c| doc.key(c)).collect())
        })
        .collect()
}

fn tuning(c: &mut impl Choose) -> Tuning {
    Tuning { tail_items: c.below(6), tail_bytes: [64, 1024, usize::MAX][c.below(3)], step: Some(1 + c.below(3000)) }
}

/// Cut points in `bytes`: anywhere, or only after newlines.
fn cuts(c: &mut impl Choose, bytes: &[u8], lines: bool) -> Vec<usize> {
    let mut cuts: Vec<usize> = (0..c.below(10)).map(|_| c.below(bytes.len() + 1)).collect();
    if lines {
        for cut in &mut cuts {
            *cut = bytes[..*cut].iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        }
    }
    cuts.push(bytes.len());
    cuts.sort_unstable();
    cuts
}

#[hegel::test(test_cases = 300)]
fn any_split_gives_the_whole_files_tree(tc: TestCase) {
    let mut c = Draws(&tc);
    let items = 1 + c.below(10);
    let events = generate::conversation::events(&mut c, items);
    let bytes = generate::conversation::jsonl(&events);
    let mut reference = whole(&bytes);
    let expected = canon(reference.doc());
    let (variant, lines) = match c.below(3) {
        0 => (bytes, false),
        1 => (bytes, true),
        _ => (generate::conversation::jsonl(&generate::conversation::split_deltas(&mut c, &events)), true),
    };
    let cuts = cuts(&mut c, &variant, lines);
    let tuning = tuning(&mut c);
    let mut rich = RichText::tuned_conversation(&variant[..cuts[0]], RING_CAPACITY, tuning);
    for pair in cuts.windows(2) {
        if c.chance(2) {
            rich.backfill(Duration::ZERO, || Duration::ZERO);
        }
        rich.append(&variant[pair[0]..pair[1]]);
    }
    while rich.backfill(Duration::ZERO, || Duration::ZERO) > 0 {}
    rich.doc().assert_rows();
    assert_eq!(outline(rich.doc()), outline(reference.doc()));
    assert_eq!(canon(rich.doc()), expected);
    // Copy All reads the items, not the order they came in.
    assert_eq!(rich.copy_all(), reference.copy_all());
}

#[hegel::test(test_cases = 300)]
fn followed_conversations_match_fresh_snapshots(tc: TestCase) {
    let mut c = Draws(&tc);
    let items = 1 + c.below(8);
    let bytes = generate::conversation::jsonl(&generate::conversation::events(&mut c, items));
    let cuts = cuts(&mut c, &bytes, false);
    let capacity = [8, 64, RING_CAPACITY][c.below(3)];
    let tuning = tuning(&mut c);
    let mut rich = RichText::tuned_conversation(&bytes[..cuts[0]], capacity, tuning);
    let every = rich.subscribe();
    let rarely = rich.subscribe();
    let (mut each, mut rare) = (Model::default(), Model::default());
    follow(&mut rich, every, &mut each);
    let mut at = 1;
    loop {
        let before = rich.generation();
        let changed = if at < cuts.len() && c.chance(2) {
            at += 1;
            rich.append(&bytes[cuts[at - 2]..cuts[at - 1]])
        } else if rich.backfill_remaining() > 0 {
            let generation = rich.generation();
            rich.backfill(Duration::ZERO, || Duration::ZERO);
            rich.generation() != generation
        } else if at < cuts.len() {
            at += 1;
            rich.append(&bytes[cuts[at - 2]..cuts[at - 1]])
        } else {
            break;
        };
        assert_eq!(rich.generation(), before + u64::from(changed));
        rich.doc().assert_rows();
        follow(&mut rich, every, &mut each);
        same(&each, &fresh(&mut rich));
        if c.chance(3) {
            follow(&mut rich, rarely, &mut rare);
        }
    }
    follow(&mut rich, rarely, &mut rare);
    let snapshot = fresh(&mut rich);
    same(&each, &snapshot);
    same(&rare, &snapshot);
}

fn line(event: &str) -> Vec<u8> {
    format!("{event}\n").into_bytes()
}

fn start(id: &str, role: &str) -> Vec<u8> {
    line(&format!(r#"{{"type":"TextMessageStart","threadId":"t","seq":1,"messageId":"{id}","role":"{role}"}}"#))
}

fn content(id: &str, delta: &str) -> Vec<u8> {
    let delta = serde_json::to_string(delta).unwrap();
    line(&format!(r#"{{"type":"TextMessageContent","threadId":"t","seq":2,"messageId":"{id}","delta":{delta}}}"#))
}

fn end(id: &str) -> Vec<u8> {
    line(&format!(r#"{{"type":"TextMessageEnd","threadId":"t","seq":3,"messageId":"{id}"}}"#))
}

const HELLO: &str = r#"{"type":"Hello","contract":2}"#;

#[test]
fn a_streaming_message_upserts_only_its_tail_and_freezes_the_rest() {
    let mut rich = RichText::open_conversation(&[line(HELLO), start("m", "assistant")].concat());
    let id = rich.subscribe();
    rich.poll(id).unwrap();
    let markdown = generate::render(&generate::large(3, 200));
    let mut previous_frozen: Vec<(Key, u64)> = vec![];
    for piece in markdown.as_bytes().chunks(37) {
        let piece = std::str::from_utf8(piece).map(str::to_owned).unwrap_or_else(|_| String::from_utf8_lossy(piece).into_owned());
        rich.append(&content("m", &piece));
        let delta = rich.poll(id).unwrap();
        let turn = rich.doc().get(Key::named(&["t", "message", "m"])).unwrap();
        let blocks: Vec<NodeId> = rich.doc().children(turn).collect();
        // Every Block but the last is frozen: it keeps its version.
        for (key, version) in &previous_frozen {
            let node = rich.doc().get(*key).expect("a frozen Block stays");
            assert_eq!(rich.doc().version(node), *version, "a frozen Block was replaced");
        }
        if let Some(delta) = delta {
            for op in &delta.ops {
                if let Op::Upsert(c) = op {
                    assert!(!previous_frozen.iter().any(|(k, _)| *k == c.key), "a frozen Block was upserted");
                }
            }
        }
        previous_frozen = blocks[..blocks.len().saturating_sub(1)].iter().map(|&b| (rich.doc().key(b), rich.doc().version(b))).collect();
    }
    // Re-parsing the tail wrote nothing to the pages but frozen Blocks.
    let written = rich.doc().text.written();
    assert!(written < markdown.len(), "{written} bytes written for {} of markdown", markdown.len());
    rich.append(&end("m"));
    let streamed = canon(rich.doc());
    let whole = whole(&[line(HELLO), start("m", "assistant"), content("m", &markdown), end("m")].concat());
    assert_eq!(streamed, canon(whole.doc()));
}

#[test]
fn an_open_fence_appends_its_lines_as_the_parser_would() {
    let mut rich = RichText::open_conversation(&[line(HELLO), start("m", "assistant"), content("m", "Run:\n\n  ~~~sh\n")].concat());
    let turn = Key::named(&["t", "message", "m"]);
    let mut so_far = "Run:\n\n  ~~~sh\n".to_owned();
    for piece in ["  echo ka", "\n   lo\n", "x ``` y\n", "~~", "~\n", "after"] {
        rich.append(&content("m", piece));
        so_far.push_str(piece);
        let parsed = RichText::open(&so_far);
        let doc = rich.doc();
        let blocks: Vec<String> =
            doc.children(doc.get(turn).unwrap()).map(|b| format!("{:?} {:?} {:?}", doc.kind(b), doc.detail(b), doc.text(b))).collect();
        let pd = parsed.doc();
        let expected: Vec<String> =
            pd.children(pd.root().unwrap()).map(|b| format!("{:?} {:?} {:?}", pd.kind(b), pd.detail(b), pd.text(b))).collect();
        assert_eq!(blocks, expected, "after {so_far:?}");
    }
}

#[test]
fn the_tail_is_repaired_and_nothing_is_held_back() {
    let rich = RichText::open_conversation(&[line(HELLO), start("m", "assistant"), content("m", "Some **bold and `co")].concat());
    let turn = rich.doc().get(Key::named(&["t", "message", "m"])).unwrap();
    let paragraph = rich.doc().children(turn).next().unwrap();
    assert_eq!(rich.doc().text(paragraph), "Some bold and co");
    let attrs: Vec<Attr> = rich.doc().spans(paragraph).iter().map(|s| s.attr).collect();
    assert_eq!(attrs, [Attr::Strong, Attr::Code]);
}

#[test]
fn repair_closes_what_is_open_and_leaves_bare_markers() {
    use super::tail::repair;
    assert_eq!(repair("a **b"), "**");
    assert_eq!(repair("a *b **c"), "***");
    assert_eq!(repair("a `b"), "`");
    assert_eq!(repair("a ~~b"), "~~");
    assert_eq!(repair("[link](https://exa"), ")");
    assert_eq!(repair("**done** and _it_"), "");
    // A marker with nothing after it yet, a bullet, a product and snake_case.
    assert_eq!(repair("**"), "");
    assert_eq!(repair("* item"), "");
    assert_eq!(repair("2 * 3"), "");
    assert_eq!(repair("snake_case"), "");
    // Only the last paragraph.
    assert_eq!(repair("a **b\n\nc"), "");
    assert_eq!(repair("`**`"), "");
}

#[test]
fn backfill_inserts_at_the_front_and_the_view_stays_still() {
    let bytes = generate::conversation::jsonl(&generate::conversation::events(&mut generate::Seeded(9), 120));
    let tuning = Tuning { tail_items: 20, tail_bytes: usize::MAX, step: Some(2_000) };
    let mut rich = RichText::tuned_conversation(&bytes, RING_CAPACITY, tuning);
    let tail_len = rich.doc().children(rich.doc().root().unwrap()).count();
    assert!(rich.backfill_remaining() > 0);
    let id = rich.subscribe();
    {
        let (doc, view) = rich.view_mut(id).unwrap();
        view.set_metrics(doc, Metrics { width: 400.0, line_height: 10.0, chars_per_line: 40.0 });
        view.set_viewport(200.0);
        view.scroll_to_end();
        view.scroll_by(doc, -150.0);
    }
    let window = |rich: &RichText| {
        let window = rich.view(id).unwrap().window(rich.doc());
        window.entries.iter().map(|e| (e.key, e.part, e.top - window.top)).collect::<Vec<_>>()
    };
    let before = window(&rich);
    let mut steps = 0;
    while rich.backfill(Duration::ZERO, || Duration::ZERO) > 0 {
        steps += 1;
        assert_eq!(window(&rich), before, "backfill step {steps} moved the view");
    }
    assert!(steps > 3);
    let all = rich.doc().children(rich.doc().root().unwrap()).count();
    assert!(all > tail_len, "{all} items after backfill, {tail_len} in the tail");
    assert_eq!(canon(rich.doc()), canon(whole(&bytes).doc()));
}

#[test]
fn keys_come_from_ids_and_last_across_reloads() {
    let a = whole(CONVERSATION);
    let b = whole(CONVERSATION);
    let keys = |rich: &RichText| rich.doc().preorder().into_iter().map(|id| rich.doc().key(id)).collect::<Vec<_>>();
    assert_eq!(keys(&a), keys(&b));
    let turn = a.doc().get(Key::named(&["t1", "message", "m1"])).unwrap();
    assert_eq!(a.doc().kind(turn), Kind::Turn);
    let tool = a.doc().get(Key::named(&["t1", "tool", "c1"])).unwrap();
    assert!(matches!(a.doc().detail(tool), Detail::Section { status: ToolStatus::Failed, tool: ToolKind::Shell, .. }));
}

#[test]
fn another_major_version_shows_a_notice_and_nothing_else() {
    let rich = whole(&[line(r#"{"type":"Hello","contract":1}"#), start("m", "user"), content("m", "hi"), end("m")].concat());
    insta::assert_snapshot!(outline(rich.doc()), @r#"
    Root
      Notice "Conversation contract 1 isn't supported (this reads 2)"
    "#);
}

#[test]
fn a_tool_call_is_pending_until_its_result() {
    let call =
        line(r#"{"type":"ToolCallStart","threadId":"t","seq":1,"toolCallId":"c","toolCallName":"Bash","title":"ls","kind":"shell"}"#);
    let mut rich = RichText::open_conversation(&[line(HELLO), call].concat());
    let status = |rich: &RichText| match rich.doc().detail(rich.doc().get(Key::named(&["t", "tool", "c"])).unwrap()) {
        Detail::Section { status, .. } => *status,
        _ => unreachable!(),
    };
    assert_eq!(status(&rich), ToolStatus::Pending);
    rich.append(&line(r#"{"type":"ToolCallResult","threadId":"t","seq":2,"toolCallId":"c","status":"ok","content":""}"#));
    assert_eq!(status(&rich), ToolStatus::Ok);
}

fn tool_status(rich: &RichText, call: &str) -> ToolStatus {
    match rich.doc().detail(rich.doc().get(Key::named(&["t", "tool", call])).unwrap()) {
        Detail::Section { status, .. } => *status,
        _ => unreachable!(),
    }
}

const INTERRUPTED: &str = r#"{"type":"RunFinished","threadId":"t","seq":3,"runId":"r","outcome":{"type":"interrupt","interrupts":[{"id":"i","reason":"tool_approval","toolCallId":"c"},{"id":"q","reason":"question","message":"Which branch?"}]}}"#;
const ANSWERED: &str = r#"{"type":"RunStarted","threadId":"t","seq":4,"runId":"r2","input":{"resume":[{"interruptId":"i","status":"resolved","payload":true}]}}"#;

#[test]
fn an_interrupt_leaves_its_call_waiting_until_it_is_answered() {
    let call = line(
        r#"{"type":"ToolCallStart","threadId":"t","seq":1,"toolCallId":"c","toolCallName":"Bash","title":"rm -rf target","kind":"shell"}"#,
    );
    let mut rich = RichText::open_conversation(&[line(HELLO), call, line(INTERRUPTED)].concat());
    assert_eq!(tool_status(&rich, "c"), ToolStatus::Waiting);
    // One that names no call shows as a question of its own.
    assert!(outline(rich.doc()).contains(r#"Paragraph "Which branch?""#), "{}", outline(rich.doc()));
    rich.append(&line(ANSWERED));
    assert_eq!(tool_status(&rich, "c"), ToolStatus::Pending);
}

const APPROVAL: &str = r#"{"type":"RunFinished","threadId":"t","seq":2,"runId":"r","outcome":{"type":"interrupt","interrupts":[{"id":"i","reason":"approval","toolCallId":"c","responseSchema":{"type":"object","required":["decision"],"properties":{"decision":{"oneOf":[{"const":"accept","title":"Approve"},{"const":"acceptForSession","title":"Approve for this session"},{"const":"decline","title":"Deny"}]}}}}]}}"#;

/// The open Interrupt surface `id`'s Items, if it shows.
fn surface(rich: &RichText, id: &str) -> Option<Vec<SurfaceItem>> {
    let node = rich.doc().get(Key::named(&[id, "ask", "surface"]))?;
    match rich.doc().detail(node) {
        Detail::Embed { media_type, surface: Some(items), .. } if media_type == SURFACE_MEDIA_TYPE => Some(items.clone()),
        _ => None,
    }
}

fn surface_key(id: &str) -> Key {
    Key::named(&[id, "ask", "surface"])
}

#[test]
fn an_approval_offers_the_producers_decisions_on_its_call_and_shows_the_one_made() {
    let call = line(
        r#"{"type":"ToolCallStart","threadId":"t","seq":1,"toolCallId":"c","toolCallName":"Bash","title":"cargo build","kind":"shell"}"#,
    );
    let mut rich = RichText::open_conversation(&[line(HELLO), call, line(APPROVAL)].concat());
    let items = surface(&rich, "i").expect("the approval's surface");
    let buttons: Vec<_> = items.iter().filter(|i| i.kind == SurfaceKind::Button).map(|i| (i.id.as_str(), i.text.as_str())).collect();
    assert_eq!(buttons, [("answer0", "Approve"), ("answer1", "Approve for this session"), ("answer2", "Deny")]);
    let parent = rich.doc().parent(rich.doc().get(surface_key("i")).unwrap());
    assert_eq!(parent.map(|p| rich.doc().key(p)), Some(Key::named(&["t", "tool", "c"])), "it shows on its call");
    let (key, reason) = rich.conversation_open_interrupt().expect("an open Interrupt");
    assert_eq!((key, reason.as_str()), (Key::named(&["t", "tool", "c"]), "approval"));

    // An input the surface doesn't take sends nothing; a decision sends its resume entry.
    assert_eq!(rich.conversation_surface_input(surface_key("i"), "nothing", Input::Press), None);
    let body = rich.conversation_surface_input(surface_key("i"), "answer1", Input::Press).expect("a body to send");
    let body: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        body["resume"][0],
        serde_json::json!({"interruptId": "i", "status": "resolved", "payload": {"decision": "acceptForSession"}})
    );

    // Every View shows the answer the stream carries, whoever chose it.
    rich.append(&line(r#"{"type":"RunStarted","threadId":"t","seq":3,"runId":"r.1","input":{"resume":[{"interruptId":"i","status":"resolved","payload":{"decision":"acceptForSession"}}]}}"#));
    let shown = outline(rich.doc());
    assert!(shown.contains(r#"Paragraph "✓ Approve for this session""#) && surface(&rich, "i").is_none(), "{shown}");
    assert_eq!(tool_status(&rich, "c"), ToolStatus::Pending);
    assert_eq!(rich.conversation_open_interrupt(), None);
    assert_eq!(rich.conversation_surface_input(surface_key("i"), "answer2", Input::Press), None);
}

#[test]
fn a_tool_call_is_found_by_its_id_in_the_thread_shown() {
    let call = line(r#"{"type":"ToolCallStart","threadId":"t","seq":1,"toolCallId":"c","toolCallName":"Task","kind":"subagent"}"#);
    let mut rich = RichText::open_conversation(&[line(HELLO), call].concat());
    rich.append(&line(r#"{"type":"RunStarted","threadId":"s","seq":1,"runId":"rs","parent":{"threadId":"t","toolCallId":"c"}}"#));
    rich.append(&line(r#"{"type":"ToolCallStart","threadId":"s","seq":2,"toolCallId":"d","toolCallName":"Bash","kind":"shell"}"#));
    assert_eq!(rich.conversation_tool_call("c"), Some(Key::named(&["t", "tool", "c"])));
    assert_eq!(rich.conversation_tool_call("d"), None, "a subagent's call is in its own thread's View");
    assert_eq!(rich.conversation_tool_call("x"), None);
}

#[test]
fn a_question_is_a_form_that_submits_once_every_field_is_answered() {
    let question = line(
        r#"{"type":"RunFinished","threadId":"t","seq":1,"runId":"r","outcome":{"type":"interrupt","interrupts":[{"id":"q","reason":"question","responseSchema":{"type":"object","required":["branch","why"],"properties":{"branch":{"title":"Branch","description":"Which branch?","anyOf":[{"const":"main","title":"main"},{"const":"dev","title":"dev"},{"type":"string","title":"Other"}]},"why":{"title":"Why","description":"Why that one?"}}}}]}}"#,
    );
    let mut rich = RichText::open_conversation(&[line(HELLO), question].concat());
    assert!(outline(rich.doc()).contains(r#"Quote Quote { alert: Some(Important) }"#), "{}", outline(rich.doc()));
    let submit = |rich: &RichText| surface(rich, "q").unwrap().into_iter().find(|i| i.id == "submit").unwrap().enabled;
    assert!(!submit(&rich));

    let key = surface_key("q");
    assert_eq!(rich.conversation_surface_input(key, "f0.choice", Input::Choose("main")), None);
    let chosen = surface(&rich, "q").unwrap().into_iter().find(|i| i.kind == SurfaceKind::Choice && i.on).map(|i| i.value);
    assert_eq!(chosen.as_deref(), Some("main"), "this View shows its choice");
    assert_eq!(rich.conversation_surface_input(key, "submit", Input::Press), None, "Why is unanswered");
    rich.conversation_surface_input(key, "f1.text", Input::Text("tests pass there"));
    assert!(submit(&rich));
    let body = rich.conversation_surface_input(key, "submit", Input::Press).expect("a body to send");
    let body: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["resume"][0]["payload"], serde_json::json!({"branch": "main", "why": "tests pass there"}));

    rich.append(&line(r#"{"type":"RunStarted","threadId":"t","seq":2,"runId":"r.1","input":{"resume":[{"interruptId":"q","status":"resolved","payload":{"branch":"main","why":"tests pass there"}}]}}"#));
    assert!(outline(rich.doc()).contains(r#"Paragraph "✓ Branch: main · Why: tests pass there""#), "{}", outline(rich.doc()));
}

#[test]
fn an_answer_backfill_reads_first_still_answers_its_interrupt() {
    let call =
        line(r#"{"type":"ToolCallStart","threadId":"t","seq":1,"toolCallId":"c","toolCallName":"Bash","title":"rm","kind":"shell"}"#);
    let bytes = [line(HELLO), call, line(INTERRUPTED), line(ANSWERED)].concat();
    let ended = whole(&bytes);
    assert_eq!(tool_status(&ended, "c"), ToolStatus::Pending);
    // A tail of only the answer: the interrupt comes in with backfill.
    let mut tail = RichText::tuned_conversation(&bytes, RING_CAPACITY, Tuning { tail_items: 0, tail_bytes: 1, step: Some(1) });
    while tail.backfill(Duration::from_secs(1), || Duration::ZERO) > 0 {}
    assert_eq!(tool_status(&tail, "c"), ToolStatus::Pending);
    assert_eq!(canon(tail.doc()), canon(ended.doc()));
}

#[test]
fn streamed_output_shows_until_the_result_replaces_it() {
    let call = line(r#"{"type":"ToolCallStart","threadId":"t","seq":1,"toolCallId":"c","toolCallName":"Bash","kind":"shell"}"#);
    let mut rich = RichText::open_conversation(&[line(HELLO), call].concat());
    rich.append(&line(
        r#"{"type":"ToolCallOutput","threadId":"t","seq":2,"toolCallId":"c","delta":"compiling\n","mediaType":"text/x-ansi"}"#,
    ));
    rich.append(&line(r#"{"type":"ToolCallOutput","threadId":"t","seq":3,"toolCallId":"c","delta":"linking\n"}"#));
    let shown = outline(rich.doc());
    assert!(shown.contains("compiling") && shown.contains("linking"), "{shown}");
    assert_eq!(tool_status(&rich, "c"), ToolStatus::Pending);
    rich.append(&line(
        r#"{"type":"ToolCallResult","threadId":"t","seq":4,"toolCallId":"c","status":"ok","mediaType":"text/x-ansi","content":"built\n"}"#,
    ));
    let shown = outline(rich.doc());
    assert!(shown.contains("built") && !shown.contains("compiling"), "{shown}");
    // Output after the result changes nothing.
    rich.append(&line(r#"{"type":"ToolCallOutput","threadId":"t","seq":5,"toolCallId":"c","delta":"late\n"}"#));
    assert!(!outline(rich.doc()).contains("late"));
}

#[test]
fn a_title_sent_after_the_start_replaces_it() {
    let call = line(r#"{"type":"ToolCallStart","threadId":"t","seq":1,"toolCallId":"c","toolCallName":"web_search"}"#);
    let mut rich = RichText::open_conversation(&[line(HELLO), call].concat());
    let head = |rich: &RichText| match rich.doc().detail(rich.doc().get(Key::named(&["t", "tool", "c"])).unwrap()) {
        Detail::Section { title, tool, .. } => (title.clone(), *tool),
        _ => unreachable!(),
    };
    assert_eq!(head(&rich).1, ToolKind::Other);
    rich.append(&line(r#"{"type":"ToolCallEnd","threadId":"t","seq":2,"toolCallId":"c","title":"parser recovery","kind":"web"}"#));
    assert_eq!(head(&rich), ("parser recovery".into(), ToolKind::Web));
    rich.append(&line(
        r#"{"type":"ToolCallResult","threadId":"t","seq":3,"toolCallId":"c","status":"ok","content":"","title":"parser error recovery"}"#,
    ));
    assert_eq!(head(&rich), ("parser error recovery".into(), ToolKind::Web));
}

#[test]
fn a_cancelled_run_reads_as_a_divider() {
    let run = [
        line(r#"{"type":"RunStarted","threadId":"t","seq":1,"runId":"r"}"#),
        line(r#"{"type":"RunFinished","threadId":"t","seq":2,"runId":"r","outcome":{"type":"cancelled"}}"#),
        line(r#"{"type":"RunFinished","threadId":"t","seq":3,"runId":"r2","outcome":{"type":"success"}}"#),
    ];
    let rich = whole(&[line(HELLO), run.concat()].concat());
    insta::assert_snapshot!(outline(rich.doc()), @r#"
    Root
      Divider "cancelled"
    "#);
}

#[test]
fn activity_is_the_open_run_and_its_running_tool() {
    let run = line(r#"{"type":"RunStarted","threadId":"t","seq":1,"runId":"r"}"#);
    let mut rich = RichText::open_conversation(&[line(HELLO), run].concat());
    assert_eq!(rich.conversation_activity(), (true, None));
    rich.append(&line(
        r#"{"type":"ToolCallStart","threadId":"t","seq":2,"toolCallId":"c","toolCallName":"Bash","title":"ls","kind":"shell"}"#,
    ));
    assert_eq!(rich.conversation_activity(), (true, Some("ls")));
    // A subagent's run and calls don't change the top-level activity.
    rich.append(&line(r#"{"type":"RunStarted","threadId":"s","seq":1,"runId":"rs","parent":{"threadId":"t","toolCallId":"c"}}"#));
    rich.append(&line(
        r#"{"type":"ToolCallStart","threadId":"s","seq":2,"toolCallId":"d","toolCallName":"Read","title":"a.rs","kind":"read"}"#,
    ));
    rich.append(&line(r#"{"type":"RunFinished","threadId":"s","seq":3,"runId":"rs"}"#));
    assert_eq!(rich.conversation_activity(), (true, Some("ls")));
    rich.append(&line(r#"{"type":"ToolCallResult","threadId":"t","seq":3,"toolCallId":"c","status":"ok","content":""}"#));
    assert_eq!(rich.conversation_activity(), (true, None));
    rich.append(&line(r#"{"type":"RunFinished","threadId":"t","seq":4,"runId":"r"}"#));
    assert_eq!(rich.conversation_activity(), (false, None));
}

#[test]
fn the_open_run_reports_when_it_started_if_its_producer_said() {
    let run = line(r#"{"type":"RunStarted","threadId":"t","seq":1,"runId":"r","timestamp":1800000000000}"#);
    let mut rich = RichText::open_conversation(&[line(HELLO), run].concat());
    assert_eq!(rich.conversation_run_started(), Some(1_800_000_000_000));
    rich.append(&line(
        r#"{"type":"RunStarted","threadId":"s","seq":1,"runId":"rs","parent":{"threadId":"t","toolCallId":"c"},"timestamp":1800000005000}"#,
    ));
    assert_eq!(rich.conversation_run_started(), Some(1_800_000_000_000), "a subagent's run is not the thread's");
    rich.append(&line(r#"{"type":"RunFinished","threadId":"t","seq":2,"runId":"r"}"#));
    assert_eq!(rich.conversation_run_started(), None);
    rich.append(&line(r#"{"type":"RunStarted","threadId":"t","seq":3,"runId":"r2"}"#));
    assert_eq!((rich.conversation_activity().0, rich.conversation_run_started()), (true, None), "an old producer's run");
}

#[test]
fn runs_an_interrupt_cuts_a_turn_into_keep_the_turns_start() {
    let status = |seq, value: &str| {
        line(&format!(
            r#"{{"type":"StateSnapshot","threadId":"t","seq":{seq},"key":"status","mediaType":"application/json","snapshot":"{value}"}}"#
        ))
    };
    let started = |seq, run: &str, timestamp: u64| {
        line(&format!(r#"{{"type":"RunStarted","threadId":"t","seq":{seq},"runId":"{run}","timestamp":{timestamp}}}"#))
    };
    let finished = |seq, run: &str| line(&format!(r#"{{"type":"RunFinished","threadId":"t","seq":{seq},"runId":"{run}"}}"#));
    let mut rich =
        RichText::open_conversation(&[line(HELLO), status(1, "idle"), started(2, "r1", 1_800_000_000_000), status(3, "running")].concat());
    assert_eq!(rich.conversation_run_started(), Some(1_800_000_000_000));
    rich.append(&[finished(4, "r1"), status(5, "requires_action"), started(6, "r1.2", 1_800_000_030_000), status(7, "running")].concat());
    assert_eq!(rich.conversation_run_started(), Some(1_800_000_000_000), "the turn goes on after its answer");
    rich.append(&[finished(8, "r1.2"), status(9, "idle")].concat());
    assert_eq!(rich.conversation_run_started(), None);
    // A producer that says it is running before the run starts.
    rich.append(&[status(10, "running"), started(11, "r2", 1_800_000_090_000)].concat());
    assert_eq!(rich.conversation_run_started(), Some(1_800_000_090_000), "a new turn starts its own time");
}

#[test]
fn a_snapshot_restating_an_open_run_reports_its_start_through_older_pages() {
    let run = |seq, id: &str, timestamp| {
        Event::RunStarted(RunStarted { thread_id: "t0".into(), seq, run_id: id.into(), timestamp: Some(timestamp), ..Default::default() })
    };
    let finished = |seq, id: &str| Event::RunFinished(RunFinished { thread_id: "t0".into(), seq, run_id: id.into(), ..Default::default() });
    let mut rich = RichText::watch_conversation(None);
    rich.receive(vec![watch_hello(1, 3), run(3, "r2", 1_800_000_060_000)]);
    assert_eq!(rich.conversation_run_started(), Some(1_800_000_060_000));
    rich.receive_page(Page { events: vec![run(1, "r1", 1_800_000_000_000), finished(2, "r1")], earlier_items: 0, oldest_seq: 1 });
    assert_eq!(rich.conversation_run_started(), Some(1_800_000_060_000), "an older run ended long ago");
}

#[test]
fn backfill_leaves_activity_to_the_newest_lines() {
    let mut events = vec![line(HELLO)];
    for i in 0..400 {
        events.push(line(&format!(r#"{{"type":"RunStarted","threadId":"t","seq":{},"runId":"r{i}"}}"#, 2 * i + 1)));
        events.push(line(&format!(r#"{{"type":"RunFinished","threadId":"t","seq":{},"runId":"r{i}"}}"#, 2 * i + 2)));
    }
    let mut rich = RichText::tuned_conversation(&events.concat(), RING_CAPACITY, Tuning { tail_items: 1, tail_bytes: 1, step: Some(64) });
    while rich.backfill(Duration::from_secs(1), || Duration::ZERO) > 0 {}
    assert_eq!(rich.conversation_activity(), (false, None));
}

#[test]
fn a_user_message_is_known_by_its_id() {
    let rich = RichText::open_conversation(&[line(HELLO), start("wh-1", "user"), start("a", "assistant")].concat());
    assert!(rich.has_user_message("wh-1"));
    assert!(!rich.has_user_message("a"));
}

/// The root's Turns, by text and how each is pending.
fn turns(doc: &Tree) -> Vec<(String, Option<Pending>)> {
    doc.children(doc.root().unwrap())
        .filter_map(|id| match *doc.detail(id) {
            Detail::Turn { pending, .. } => {
                let text = doc.children(id).map(|c| doc.text(c).to_owned()).collect::<Vec<_>>().join("");
                Some((text, pending))
            }
            _ => None,
        })
        .collect()
}

const MODES: &str = r#"{"type":"Hello","contract":2,"threadId":"t","capabilities":{"input":true,"modes":["steer","queue"]}}"#;

// A thread's hello names the input modes it offers besides the producer's
// own choice; one that names none offers none.
#[test]
fn a_threads_modes_come_from_its_hello() {
    assert_eq!(RichText::open_conversation(&line(MODES)).conversation_modes(), ["steer", "queue"]);
    assert!(RichText::open_conversation(&line(HELLO)).conversation_modes().is_empty());
    assert!(RichText::open("# hi").conversation_modes().is_empty());
}

fn pending_key(id: &str) -> Key {
    Key::named(&["", "pending", id])
}

// Remove is offered only for a queued prompt, and only by a thread that lets
// one be withdrawn.
#[test]
fn only_a_queued_prompt_of_a_thread_that_withdraws_offers_remove() {
    let pending = |hello: &str| {
        let mut rich =
            RichText::open_conversation(&[line(hello), line(r#"{"type":"RunStarted","threadId":"t","seq":1,"runId":"r"}"#)].concat());
        rich.pend_user_message("wh-1", "Steer", Pending::Steering);
        rich.pend_user_message("wh-2", "Next", Pending::Queued);
        rich.pend_user_message("wh-3", "Plain", Pending::Sent);
        rich
    };
    let rich = pending(MODES);
    assert!(!rich.conversation_withdraws());
    assert_eq!(["wh-1", "wh-2", "wh-3"].map(|id| rich.removable(pending_key(id))), [None; 3]);
    let mut rich =
        pending(r#"{"type":"Hello","contract":2,"threadId":"t","capabilities":{"input":true,"modes":["steer","queue"],"withdraw":true}}"#);
    assert!(rich.conversation_withdraws());
    assert_eq!(["wh-1", "wh-2", "wh-3"].map(|id| rich.removable(pending_key(id))), [None, Some("wh-2"), None]);
    // Once it starts, it is the producer's message: nothing to withdraw.
    rich.append(&[start("wh-2", "user"), content("wh-2", "Next"), end("wh-2")].concat());
    assert_eq!(rich.removable(pending_key("wh-2")), None);
    assert_eq!(rich.removable(Key::named(&["t", "message", "wh-2"])), None);
}

#[derive(Debug)]
enum Step {
    Pend(Pending),
    Reply,
    Echo(usize),
}

// Sent prompts wait at the conversation's end, under the running turn,
// each marked as it was sent, while the turn's own messages go above them:
// a queued one stays below the rest, since it starts only once the turn
// ends. A prompt's echo takes its place, and once every prompt has echoed
// the tree is as if none was ever pending. The steps draw every mark,
// replies between them, and echoes in any order, of any pending prompt.
#[hegel::test(test_cases = 200)]
fn pending_prompts_wait_under_the_running_turn_until_they_echo(tc: TestCase) {
    let mut c = Draws(&tc);
    let mut bytes = [line(MODES), line(r#"{"type":"RunStarted","threadId":"t","seq":1,"runId":"r"}"#)].concat();
    let mut rich = RichText::open_conversation(&bytes);
    let mut waiting: Vec<(String, Pending)> = vec![];
    let (mut sent, mut replies) = (0, 0);
    let steps = 1 + c.below(16);
    for _ in 0..steps {
        let step = match c.below(3) {
            0 => Step::Pend([Pending::Sent, Pending::Steering, Pending::Queued][c.below(3)]),
            1 => Step::Reply,
            _ if waiting.is_empty() => Step::Reply,
            _ => Step::Echo(c.below(waiting.len())),
        };
        let more = match step {
            Step::Pend(how) => {
                sent += 1;
                let id = format!("wh-{sent}");
                rich.pend_user_message(&id, &id, how);
                waiting.push((id, how));
                vec![]
            }
            Step::Reply => {
                replies += 1;
                let id = format!("a{replies}");
                [start(&id, "assistant"), content(&id, &id), end(&id)].concat()
            }
            Step::Echo(i) => {
                let (id, _) = waiting.remove(i);
                [start(&id, "user"), content(&id, &id), end(&id)].concat()
            }
        };
        rich.append(&more);
        bytes.extend(more);
        let shown = turns(rich.doc());
        let mut expected: Vec<_> = waiting.iter().filter(|(_, how)| *how != Pending::Queued).collect();
        expected.extend(waiting.iter().filter(|(_, how)| *how == Pending::Queued));
        let tail: Vec<_> = shown[shown.len() - waiting.len()..].iter().map(|(text, how)| (text.as_str(), *how)).collect();
        assert_eq!(tail, expected.iter().map(|(id, how)| (id.as_str(), Some(*how))).collect::<Vec<_>>(), "{step:?}");
        assert!(shown[..shown.len() - waiting.len()].iter().all(|(_, how)| how.is_none()), "{step:?}");
    }
    for (id, _) in std::mem::take(&mut waiting) {
        let echo = [start(&id, "user"), content(&id, &id), end(&id)].concat();
        rich.append(&echo);
        bytes.extend(echo);
    }
    assert_eq!(canon(rich.doc()), canon(RichText::open_conversation(&bytes).doc()));
}

#[test]
fn a_withdrawn_prompt_leaves_nothing_behind() {
    let head = [line(HELLO), start("a", "assistant"), content("a", "Hello"), end("a")].concat();
    let mut rich = RichText::open_conversation(&head);
    rich.pend_user_message("wh-1", "Do the thing", Pending::Sent);
    rich.withdraw_user_message("wh-1");
    assert_eq!(canon(rich.doc()), canon(RichText::open_conversation(&head).doc()));
}

/// A node's subtree below it, as [`canon`] has it.
fn canon_under(doc: &Tree, id: NodeId, out: &mut Vec<(NodeContent, Vec<Key>)>) {
    for child in doc.children(id) {
        let mut content = doc.content(child);
        content.version = 0;
        out.push((content, doc.children(child).map(|c| doc.key(c)).collect()));
        canon_under(doc, child, out);
    }
}

// A subagent's thread opened as its own View shows what its Section holds
// in the whole conversation, at its root, and nothing else: however the
// file is cut into a tail and backfill. Generated conversations without a
// subagent have nothing to check.
#[hegel::test(test_cases = 300)]
fn a_threads_view_is_what_its_section_holds(tc: TestCase) {
    let mut c = Draws(&tc);
    let items = 4 + c.below(12);
    let events = generate::conversation::events(&mut c, items);
    let threads: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            conversation_events::Event::RunStarted(r) if r.parent.is_some() => Some(r.thread_id.clone()),
            _ => None,
        })
        .collect();
    if threads.is_empty() {
        return;
    }
    let thread = &threads[c.below(threads.len())];
    let bytes = generate::conversation::jsonl(&events);
    let reference = whole(&bytes);
    let doc = reference.doc();
    let section = doc.get(Key::named(&[thread, "thread"])).expect("a subagent's Section");
    let mut expected = vec![];
    canon_under(doc, section, &mut expected);
    let mut rich = RichText::tuned_thread(&bytes, RING_CAPACITY, tuning(&mut c), Some(thread));
    while rich.backfill(Duration::ZERO, || Duration::ZERO) > 0 {}
    rich.doc().assert_rows();
    let mut shown = vec![];
    canon_under(rich.doc(), rich.doc().root().unwrap(), &mut shown);
    assert_eq!(shown, expected);
}

#[test]
fn copy_actions_copy_a_message_a_tool_output_and_a_command() {
    let rich = whole(CONVERSATION);
    let copy = |thread: &str, kind: &str, id: &str, action| rich.copy_action(Key::named(&[thread, kind, id]), action);
    // A message's markdown, as plain text.
    assert_eq!(
        copy("t1", "message", "m1", CopyAction::Message).as_deref(),
        Some("Why does `ka lo` fail? See [the log][log].\n\n[log]: https://example.com/log")
    );
    // Output as shown: the carriage return's rewrite, without escapes.
    assert_eq!(copy("t1", "tool", "c1", CopyAction::ToolOutput).as_deref(), Some("error: ka lo\n100%\nsee the docs"));
    assert_eq!(copy("t1", "tool", "c1", CopyAction::Command).as_deref(), Some("cargo test"));
    // A diff's patch and a markdown result as they came.
    assert_eq!(copy("t1", "tool", "c2", CopyAction::ToolOutput).as_deref(), Some("--- a/src/lib.rs\n+++ b/src/lib.rs\n-ka\n+lo"));
    assert_eq!(copy("t1", "tool", "c3", CopyAction::ToolOutput).as_deref(), Some("# Notes\n\n- one\n- two"));
    // What doesn't apply copies nothing: an image's output, a call with no
    // command, a pending call's output, a message's output, reasoning.
    assert_eq!(copy("t1", "tool", "c4", CopyAction::ToolOutput), None);
    assert_eq!(copy("t1", "tool", "c2", CopyAction::Command), None);
    assert_eq!(copy("t1", "tool", "c5", CopyAction::ToolOutput), None);
    assert_eq!(copy("t1", "message", "m1", CopyAction::ToolOutput), None);
    assert_eq!(copy("t1", "reasoning", "rs1", CopyAction::Message), None);
    // What can be copied is exactly what copies something.
    for id in rich.doc().preorder() {
        for action in CopyAction::ALL {
            let key = rich.doc().key(id);
            assert_eq!(rich.can_copy(key, action), rich.copy_action(key, action).is_some(), "{key:?} {action:?}");
        }
    }
    // Markdown has no conversation to copy from.
    assert_eq!(RichText::open("# hi").copy_action(Key::ROOT, CopyAction::Message), None);
}

#[test]
fn copy_all_is_the_transcript_without_reasoning() {
    let tuning = Tuning { tail_items: 2, tail_bytes: usize::MAX, step: Some(64) };
    let mut rich = RichText::tuned_conversation(CONVERSATION, RING_CAPACITY, tuning);
    // Copied before backfill reaches the start, it still has all of it.
    assert!(rich.backfill_remaining() > 0);
    insta::assert_snapshot!("transcript", rich.copy_all().unwrap());
    assert_eq!(RichText::open("# hi").copy_all(), None);
}

// Pasted as markdown, a notice stays one quote, every line of it, and a
// Divider isn't read as a rule or a heading.
#[test]
fn copy_all_quotes_a_notice_whole_and_keeps_a_divider_out_of_headings() {
    let error = line(r#"{"type":"RunError","threadId":"t","seq":1,"message":"first line\nsecond line"}"#);
    let compaction = line(r#"{"type":"Custom","threadId":"t","seq":2,"name":"compaction","value":{}}"#);
    let all = RichText::open_conversation(&[line(HELLO), error, compaction].concat()).copy_all().unwrap();
    assert_eq!(all, "> first line\n> second line\n\n*— compaction —*");
}

/// What a Tool Run must be, wherever it is: two or more calls, its summary
/// counting them, and maximal, so no call or run sits beside another.
fn assert_tool_runs(doc: &Tree) {
    let call = |id: NodeId| matches!(doc.detail(id), Detail::Section { section: SectionKind::Tool, .. });
    for parent in doc.preorder() {
        let children: Vec<NodeId> = doc.children(parent).collect();
        if doc.kind(parent) != Kind::ToolRun {
            for pair in children.windows(2) {
                let grouped = |id| call(id) || doc.kind(id) == Kind::ToolRun;
                assert!(!(grouped(pair[0]) && grouped(pair[1])), "{:?} and {:?} are one run", doc.key(pair[0]), doc.key(pair[1]));
            }
            continue;
        }
        assert!(children.len() >= 2 && children.iter().all(|&c| call(c)), "{:?} holds only calls, two or more", doc.key(parent));
        let calls: Vec<(ToolKind, ToolStatus)> = children
            .iter()
            .map(|&c| match doc.detail(c) {
                Detail::Section { tool, status, .. } => (*tool, *status),
                _ => unreachable!(),
            })
            .collect();
        let count = |f: &dyn Fn(ToolKind, ToolStatus) -> bool| calls.iter().filter(|&&(k, s)| f(k, s)).count() as u32;
        let Detail::ToolRun(summary) = doc.detail(parent) else { panic!("a Tool Run's detail") };
        assert_eq!(
            [summary.commands, summary.edits, summary.reads, summary.searches, summary.others, summary.failed],
            [
                count(&|k, _| k == ToolKind::Shell),
                count(&|k, _| k == ToolKind::Edit),
                count(&|k, _| k == ToolKind::Read),
                count(&|k, _| k == ToolKind::Search),
                count(&|k, _| matches!(k, ToolKind::Agent | ToolKind::Web | ToolKind::Mcp | ToolKind::Other)),
                count(&|_, s| matches!(s, ToolStatus::Failed | ToolStatus::Cancelled)),
            ]
        );
        assert_eq!(summary.failed > 0, (summary.failed_at as usize) < summary.text.len());
    }
}

#[hegel::test(test_cases = 300)]
fn tool_runs_are_the_maximal_runs_of_calls_streamed_or_whole(tc: TestCase) {
    let mut c = Draws(&tc);
    let items = 1 + c.below(12);
    let events = generate::conversation::events(&mut c, items);
    let bytes = generate::conversation::jsonl(&events);
    let reference = whole(&bytes);
    assert_tool_runs(reference.doc());
    // Every call is still there, in a run or not.
    for event in &events {
        let calls: Vec<(&str, &str)> = match event {
            conversation_events::Event::ToolCallStart(e) => vec![(&e.thread_id, &e.tool_call_id)],
            conversation_events::Event::MessagesSnapshot(e) => {
                e.messages.iter().flat_map(|m| &m.tool_calls).map(|call| (e.thread_id.as_str(), call.id.as_str())).collect()
            }
            _ => vec![],
        };
        for (thread, id) in calls {
            assert!(reference.doc().get(Key::named(&[thread, "tool", id])).is_some(), "{thread} {id} is in the tree");
        }
    }
    // Event by event, as a live conversation streams.
    let mut rich = RichText::open_conversation(&bytes[..0]);
    let mut at = 0;
    for event in &events {
        let line = generate::conversation::jsonl(std::slice::from_ref(event));
        rich.append(&bytes[at..at + line.len()]);
        at += line.len();
        rich.doc().assert_rows();
        assert_tool_runs(rich.doc());
    }
    assert_eq!(canon(rich.doc()), canon(reference.doc()));
}

#[test]
fn a_tool_run_counts_its_calls_by_kind_then_failures() {
    use ToolKind::*;
    use ToolStatus::*;
    let summary = |calls: &[(ToolKind, ToolStatus)]| RunSummary::new(calls.iter().copied()).text;
    let calls = [(Shell, Ok), (Read, Ok), (Edit, Failed), (Shell, Cancelled), (Edit, Ok), (Shell, Pending)];
    assert_eq!(summary(&calls), "Ran 3 commands · edited 2 files · read 1 file · 2 failed");
    let s = RunSummary::new(calls);
    assert_eq!(&s.text[s.failed_at as usize..], "2 failed");
    assert_eq!(summary(&[(Search, Ok), (Agent, Ok), (Web, Waiting), (Mcp, Ok)]), "Ran 1 search · called 3 other tools");
    assert_eq!(summary(&[(Read, Ok), (Read, Ok)]), "Read 2 files");
    let s = RunSummary::new([(Read, Ok), (Read, Ok)]);
    assert_eq!(s.failed_at as usize, s.text.len());
}

#[test]
fn a_calls_duration_is_from_its_start_to_its_result() {
    let call = line(
        r#"{"type":"ToolCallStart","threadId":"t","seq":1,"toolCallId":"c","toolCallName":"Bash","kind":"shell","timestamp":1800000000000}"#,
    );
    let timed = line(r#"{"type":"ToolCallResult","threadId":"t","seq":2,"toolCallId":"c","content":"","timestamp":1800000002500}"#);
    let untimed = line(r#"{"type":"ToolCallResult","threadId":"t","seq":2,"toolCallId":"c","content":""}"#);
    let duration = |events: &[&[u8]]| {
        let rich = RichText::open_conversation(&[&line(HELLO)[..]].iter().chain(events).copied().collect::<Vec<_>>().concat());
        match rich.doc().detail(rich.doc().get(Key::named(&["t", "tool", "c"])).unwrap()) {
            Detail::Section { duration_ms, .. } => *duration_ms,
            _ => unreachable!(),
        }
    };
    assert_eq!(duration(&[&call, &timed]), Some(2500));
    // A result stamped before its start, by clock skew: no duration.
    let early = line(r#"{"type":"ToolCallResult","threadId":"t","seq":2,"toolCallId":"c","content":"","timestamp":1799999999000}"#);
    assert_eq!(duration(&[&call, &early]), None);
    assert_eq!(duration(&[&call, &untimed]), None);
    assert_eq!(duration(&[&call]), None);
}

#[test]
fn a_calls_title_and_input_follow_its_kind() {
    // The title a header shows, and the call's input Block, if it has one.
    let shown = |name: &str, title: &str, kind: &str, args: &str| {
        let start = format!(
            r#"{{"type":"ToolCallStart","threadId":"t","seq":1,"toolCallId":"c","toolCallName":"{name}","title":"{title}","kind":"{kind}"}}"#
        );
        let args = serde_json::to_string(args).unwrap();
        let args = format!(r#"{{"type":"ToolCallArgs","threadId":"t","seq":2,"toolCallId":"c","delta":{args}}}"#);
        let rich = RichText::open_conversation(&[line(HELLO), line(&start), line(&args)].concat());
        let doc = rich.doc();
        let call = doc.get(Key::named(&["t", "tool", "c"])).unwrap();
        let Detail::Section { title, .. } = doc.detail(call) else { unreachable!() };
        let input = doc.children(call).next().filter(|&c| doc.kind(c) == Kind::Input).map(|c| doc.text(c).to_owned());
        (title.clone(), input)
    };
    let s = |text: &str| Some(text.to_owned());
    // A described command keeps its description; an undescribed one shows
    // its first line. Its input is the whole command.
    assert_eq!(shown("Bash", "Run the tests", "shell", r#"{"command":"cargo test\necho done"}"#).0, "Run the tests");
    assert_eq!(shown("Bash", "", "shell", r#"{"command":"cargo test\necho done"}"#), ("cargo test".into(), s("cargo test\necho done")));
    // An edit or a read shows its path, a search its pattern.
    assert_eq!(shown("Edit", "Fix it", "edit", r#"{"file_path":"src/lib.rs","old_string":"a"}"#).0, "src/lib.rs");
    assert_eq!(shown("Read", "", "read", r#"{"file_path":"notes.md"}"#), ("notes.md".into(), s(r#"{"file_path":"notes.md"}"#)));
    assert_eq!(shown("Grep", "", "search", r#"{"pattern":"ka.*lo","path":"src"}"#).0, "ka.*lo");
    // Anything else without a title: its name and its first argument.
    assert_eq!(shown("Fetch", "", "web", r#"{"url":"https://example.com"}"#).0, "Fetch https://example.com");
    // Input is compact JSON, long strings folded; none for no arguments.
    let long = "x".repeat(100);
    let (_, input) = shown("Write", "", "edit", &format!(r#"{{"file_path":"a.rs","content":"{long}"}}"#));
    assert_eq!(input, s(&format!(r#"{{"content":"{}…","file_path":"a.rs"}}"#, "x".repeat(60))));
    assert_eq!(shown("Todo", "", "other", "{}"), (String::new(), None));
    assert_eq!(shown("Todo", "", "other", ""), (String::new(), None));
}

// A call's input is restaged with each change to the call, but the Tree
// keeps a node whose key and content match, so only a changed input reaches
// a View: a result leaves it alone, and more arguments update it in place.
#[test]
fn a_calls_input_changes_only_when_its_arguments_do() {
    let start = line(r#"{"type":"ToolCallStart","threadId":"t","seq":1,"toolCallId":"c","toolCallName":"Bash","kind":"shell"}"#);
    let args = |seq: u32, delta: &str| {
        let delta = serde_json::to_string(delta).unwrap();
        line(&format!(r#"{{"type":"ToolCallArgs","threadId":"t","seq":{seq},"toolCallId":"c","delta":{delta}}}"#))
    };
    let mut rich = RichText::open_conversation(&[line(HELLO), start, args(2, r#"{"command":"ls"#)].concat());
    let id = rich.subscribe();
    rich.poll(id).unwrap();
    let call = Key::named(&["t", "tool", "c"]);
    let first = rich.doc().children(rich.doc().get(call).unwrap()).next().unwrap();
    // Arguments still streaming in aren't JSON yet: shown as they are.
    assert_eq!((rich.doc().kind(first), rich.doc().text(first)), (Kind::Input, r#"{"command":"ls"#));
    let input = rich.doc().key(first);
    let touches = |delta: Option<Delta>| {
        delta.into_iter().flat_map(|d| d.ops).any(|op| match op {
            Op::Upsert(c) => c.key == input,
            Op::Remove(key) => key == input,
            Op::Children { parent, ops } => parent == input || ops.iter().any(|o| matches!(o, ListOp::Insert { key, .. } if *key == input)),
        })
    };
    rich.append(&args(3, r#" -l"}"#));
    let delta = rich.poll(id).unwrap();
    assert!(delta.as_ref().is_some_and(|d| d.ops.iter().any(|op| matches!(op, Op::Upsert(c) if c.key == input && c.text == "ls -l"))));
    assert!(!delta.unwrap().ops.iter().any(|op| matches!(op, Op::Remove(key) if *key == input)), "updated in place");
    rich.append(&line(r#"{"type":"ToolCallResult","threadId":"t","seq":4,"toolCallId":"c","content":"a\nb\n"}"#));
    assert!(!touches(rich.poll(id).unwrap()), "a result leaves the input alone");
}

#[test]
fn a_search_matchs_location_is_its_path_and_line() {
    use super::conversation::location;
    fn at(line: &str) -> &str {
        &line[..location(line)]
    }
    assert_eq!(at("src/a.rs:3: flaky"), "src/a.rs:3");
    assert_eq!(at("a:1"), "a:1");
    assert_eq!(at("a:1:2"), "a:1");
    assert_eq!(at("a:1-context"), "a:1");
    assert_eq!(at(r"C:\x:3: y"), r"C:\x:3");
    // A path alone, a line that isn't one, and a colon first.
    assert_eq!(at("src/a.rs"), "");
    assert_eq!(at("note: 12 apples"), "");
    assert_eq!(at("foo: 12-bar"), "");
    assert_eq!(at(":3"), "");
}

#[test]
fn a_reads_language_comes_from_a_path_only() {
    let language = |title: &str, args: &str| {
        let start = format!(
            r#"{{"type":"ToolCallStart","threadId":"t","seq":1,"toolCallId":"c","toolCallName":"Read","title":"{title}","kind":"read"}}"#
        );
        let args = serde_json::to_string(args).unwrap();
        let args = format!(r#"{{"type":"ToolCallArgs","threadId":"t","seq":2,"toolCallId":"c","delta":{args}}}"#);
        let result = line(r#"{"type":"ToolCallResult","threadId":"t","seq":3,"toolCallId":"c","content":"x\n"}"#);
        let rich = RichText::open_conversation(&[line(HELLO), line(&start), line(&args), result].concat());
        let call = rich.doc().get(Key::named(&["t", "tool", "c"])).unwrap();
        let code = rich.doc().children(call).find(|&c| rich.doc().kind(c) == Kind::Code).unwrap();
        match rich.doc().detail(code) {
            Detail::Code { language } => language.clone(),
            _ => unreachable!(),
        }
    };
    assert_eq!(language("Read config", r#"{"file_path":"src/lib.rs"}"#), "rs");
    assert_eq!(language("src/tides.md", ""), "md");
    assert_eq!(language("Read v1.2", ""), "");
    assert_eq!(language("notes", r#"{"file_path":"v1.2"}"#), "");
}

// A later snapshot can leave a call with no arguments: its input Block goes,
// and its output stays where it was.
#[test]
fn a_call_whose_arguments_go_loses_its_input() {
    let start = line(r#"{"type":"ToolCallStart","threadId":"t","seq":1,"toolCallId":"c","toolCallName":"Bash","kind":"shell"}"#);
    let args = line(r#"{"type":"ToolCallArgs","threadId":"t","seq":2,"toolCallId":"c","delta":"{\"command\":\"ls\"}"}"#);
    let result = line(r#"{"type":"ToolCallResult","threadId":"t","seq":3,"toolCallId":"c","content":"a\n"}"#);
    let snapshot = line(
        r#"{"type":"MessagesSnapshot","threadId":"t","seq":4,"messages":[{"id":"m","role":"assistant","toolCalls":[{"id":"c","type":"function","function":{"name":"Bash","arguments":""},"kind":"shell"}]}]}"#,
    );
    let mut rich = RichText::open_conversation(&[line(HELLO), start, args, result].concat());
    let kinds = |rich: &RichText| {
        let call = rich.doc().get(Key::named(&["t", "tool", "c"])).unwrap();
        rich.doc().children(call).map(|c| rich.doc().kind(c)).collect::<Vec<_>>()
    };
    assert_eq!(kinds(&rich), [Kind::Input, Kind::Log]);
    rich.append(&snapshot);
    rich.doc().assert_rows();
    assert_eq!(kinds(&rich), [Kind::Log]);
}

#[test]
fn arguments_close_only_when_their_value_does_outside_strings() {
    use super::conversation::Nesting;
    let closed = |pieces: &[&str]| {
        let mut nesting = Nesting::default();
        pieces.iter().for_each(|p| nesting.feed(p));
        nesting.closed()
    };
    let cases: &[(&[&str], bool)] = &[
        (&[r#"{"a":1}"#], true),
        (&[r#"{"a":"#, "1", "}"], true),
        (&[r#"{"a":[{"b":2}"#], false),
        (&[r#"[1,[2]]"#], true),
        // Braces and brackets inside a string don't count.
        (&[r#"{"a":"}]"#], false),
        (&[r#"{"a":"}]"}"#], true),
        // An escaped quote doesn't end a string; an escaped backslash
        // before one does, even split across deltas.
        (&[r#"{"a":"\"}"#], false),
        (&[r#"{"a":"\\"}"#], true),
        (&[r#"{"a":"\"#, r#"\"}"#], true),
        (&[r#"{"a":"\"#, r#""}"#], false),
        // Nothing opened yet, or a bare scalar.
        (&[""], false),
        (&["42"], false),
    ];
    for (pieces, want) in cases {
        assert_eq!(closed(pieces), *want, "{pieces:?}");
    }
}

/// What "↓ N new" counts, written apart from the View's own scan.
fn items(doc: &Tree) -> Vec<Key> {
    let root = doc.root();
    doc.entries()
        .iter()
        .filter(|e| match e.part {
            Part::Header => {
                matches!(doc.kind(e.node), Kind::Turn | Kind::Section) || (doc.parent(e.node) == root && doc.kind(e.node) != Kind::ToolRun)
            }
            Part::Block => doc.parent(e.node) == root,
            Part::Footer => false,
        })
        .map(|e| doc.key(e.node))
        .collect()
}

/// Follow-tail as a conversation's file grows (#617, #541 decision 6).
#[hegel::test(test_cases = 300)]
fn a_view_follows_a_growing_conversation(tc: TestCase) {
    let mut c = Draws(&tc);
    let count = 1 + c.below(12);
    let events = generate::conversation::events(&mut c, count);
    let bytes = generate::conversation::jsonl(&generate::conversation::split_deltas(&mut c, &events));
    let cuts = cuts(&mut c, &bytes, false);
    let mut rich = RichText::open_conversation(&bytes[..cuts[0]]);
    while rich.backfill(Duration::ZERO, || Duration::ZERO) > 0 {}
    let id = rich.subscribe();
    {
        let (doc, view) = rich.view_mut(id).unwrap();
        view.set_metrics(doc, Metrics { width: 200.0, line_height: 10.0, chars_per_line: 20.0 });
        view.set_viewport(20.0 + c.below(200) as f64);
        view.scroll_to_end();
    }
    // The items there were when follow broke, and the last of them.
    let mut broke: Option<(Vec<Key>, Option<Key>)> = None;
    for pair in cuts.windows(2) {
        let (doc, view) = rich.view_mut(id).unwrap();
        match c.below(5) {
            0 => view.scroll_by(doc, -(1.0 + c.below(300) as f64)),
            1 => view.scroll_by(doc, 1.0 + c.below(300) as f64),
            2 => view.scroll_to_end(),
            3 => {
                // Expanding a Section in view.
                let window = view.window(doc);
                let shown = |e: &&WindowEntry| e.part == Part::Header && e.top >= window.top && e.top < window.top + window.viewport;
                let sections: Vec<Key> = window
                    .entries
                    .iter()
                    .filter(shown)
                    .map(|e| e.key)
                    .filter(|&k| doc.kind(doc.get(k).unwrap()) == Kind::Section)
                    .collect();
                if !sections.is_empty() {
                    let key = sections[c.below(sections.len())];
                    let (was_following, last) = (view.at_end(), items(doc).last().copied());
                    view.set_collapsed(doc, key, true).unwrap();
                    let window = view.window(doc);
                    let header = window.entries.iter().find(|e| e.key == key && e.part == Part::Header).unwrap();
                    if header.top >= window.top && header.top < window.top + window.viewport {
                        view.set_collapsed(doc, key, false).unwrap();
                        assert!(!view.at_end(), "expanding a Section in view turns follow off");
                        assert_eq!(view.anchor().map(|a| (a.key, a.part)), Some((key, Part::Header)), "and anchors on it");
                        if was_following {
                            broke = Some((items(doc), last));
                        }
                    }
                }
            }
            _ => {}
        }
        if view.at_end() {
            broke = None;
        } else if broke.is_none() {
            broke = Some((items(doc), items(doc).last().copied()));
        }
        let before = view.window(doc);
        let anchor = view.anchor();
        let anchor_top =
            anchor.and_then(|a| before.entries.iter().find(|e| e.key == a.key && e.part == a.part)).map(|e| e.top - before.top);
        rich.append(&bytes[pair[0]..pair[1]]);
        let (doc, view) = rich.view_mut(id).unwrap();
        let window = view.window(doc);
        if before.at_end {
            assert!(window.at_end, "growth never breaks follow");
            assert_eq!(window.top, (window.total - window.viewport).max(0.0), "a following View stays pinned to the end");
            assert_eq!(window.new, 0);
            continue;
        }
        assert!(!window.at_end, "growth never re-arms follow");
        // Its offset in the viewport can change: where the end held it back,
        // it moves to where it shows (checked below).
        let point = |a: Option<Anchor>| a.map(|a| (a.key, a.part, a.position));
        assert_eq!(point(view.anchor()), point(anchor), "growth never moves a reader's anchor");
        if let (Some(a), Some(was)) = (anchor, anchor_top) {
            let now = window.entries.iter().find(|e| e.key == a.key && e.part == a.part).map(|e| e.top - window.top);
            if window.top > 0.0 && window.top < (window.total - window.viewport).max(0.0) {
                assert_eq!(now, Some(was), "nor where the anchor shows");
            }
        }
        let (seen, last) = broke.as_ref().unwrap();
        let now = items(doc);
        let after = last.map_or(0, |k| now.iter().position(|&n| n == k).unwrap() + 1);
        assert!(now[..after].iter().all(|k| seen.contains(k)), "a new item came before the last seen");
        assert_eq!(window.new as usize, now.len() - after, "items after the last one seen are new");
    }
    let (doc, view) = rich.view_mut(id).unwrap();
    view.scroll_to_end();
    let window = view.window(doc);
    assert!(window.at_end && window.new == 0, "jumping to the end re-arms follow");
}

#[test]
fn a_late_title_that_backfill_reads_before_its_start_still_wins() {
    let bytes = [
        line(HELLO),
        line(r#"{"type":"ToolCallStart","threadId":"t","seq":1,"toolCallId":"c","toolCallName":"web_search","title":"first"}"#),
        line(r#"{"type":"ToolCallEnd","threadId":"t","seq":2,"toolCallId":"c","title":"latest","kind":"web"}"#),
    ]
    .concat();
    let ended = whole(&bytes);
    let mut tail = RichText::tuned_conversation(&bytes, RING_CAPACITY, Tuning { tail_items: 0, tail_bytes: 1, step: Some(1) });
    while tail.backfill(Duration::from_secs(1), || Duration::ZERO) > 0 {}
    let head = |rich: &RichText| match rich.doc().detail(rich.doc().get(Key::named(&["t", "tool", "c"])).unwrap()) {
        Detail::Section { title, tool, .. } => (title.clone(), *tool),
        _ => unreachable!(),
    };
    assert_eq!(head(&tail), ("latest".into(), ToolKind::Web));
    assert_eq!(canon(tail.doc()), canon(ended.doc()));
}

#[test]
fn streamed_output_keeps_its_tail() {
    let call = line(r#"{"type":"ToolCallStart","threadId":"t","seq":1,"toolCallId":"c","toolCallName":"Bash","kind":"shell"}"#);
    let mut rich = RichText::open_conversation(&[line(HELLO), call].concat());
    // 40 deltas with no media type of 25 lines each, about 60 KiB.
    for d in 0..40 {
        let lines: String = (0..25).map(|l| format!("\\u001b[32mline {:04}\\u001b[0m {}\\n", d * 25 + l, "x".repeat(40))).collect();
        let delta = format!(r#"{{"type":"ToolCallOutput","threadId":"t","seq":{},"toolCallId":"c","delta":"{lines}"}}"#, d + 2);
        rich.append(&line(&delta));
    }
    let shown = outline(rich.doc());
    // The oldest lines are gone and the newest shown, and the escapes are
    // read as colours, as any type but markdown, a diff or an image is.
    assert!(shown.contains("line 0999") && !shown.contains("line 0000"), "{shown}");
    assert!(!shown.contains("[32m"));
    assert!(shown.len() < 3 * 16 * 1024);
}

#[test]
fn a_question_read_twice_is_one_notice() {
    let asked = line(
        r#"{"type":"RunFinished","threadId":"t","seq":2,"runId":"r","outcome":{"type":"interrupt","interrupts":[{"id":"q","reason":"question","message":"Which branch?"}]}}"#,
    );
    let rich = whole(&[line(HELLO), asked.clone(), asked].concat());
    assert_eq!(outline(rich.doc()).matches("Which branch?").count(), 1);
}

/// `events` as one watch stream numbers them: a `seq` each, in order,
/// whatever thread it belongs to.
fn numbered(events: &[Event]) -> Vec<Event> {
    events
        .iter()
        .filter(|e| !matches!(e, Event::Hello(_)))
        .enumerate()
        .map(|(i, event)| {
            let mut value = serde_json::to_value(event).unwrap();
            value["seq"] = (i as u64 + 1).into();
            serde_json::from_value(value).unwrap()
        })
        .collect()
}

fn watch_hello(earlier: usize, oldest_seq: u64) -> Event {
    let snapshot = Some(conversation_events::Snapshot { earlier_items: earlier as u64, oldest_seq });
    Event::Hello(conversation_events::Hello {
        contract: conversation_events::CONTRACT,
        thread_id: "t0".into(),
        snapshot,
        ..Default::default()
    })
}

// A `seq` only orders events, as one may come from a byte offset, and
// `earlierItems` may be a guess: only an empty page, or a `seq` nothing is
// before, says there is no more.
#[hegel::test(test_cases = 300)]
fn a_watched_thread_paged_back_in_any_steps_matches_one_read_whole(tc: TestCase) {
    let mut c = Draws(&tc);
    let items = 1 + c.below(10);
    let file = generate::conversation::events(&mut c, items);
    let mut seqs = vec![];
    for _ in 0..file.len() {
        seqs.push(seqs.last().unwrap_or(&0) + 1 + c.below(40) as u64);
    }
    let events: Vec<Event> = (numbered(&file).iter().zip(&seqs))
        .map(|(event, seq)| {
            let mut value = serde_json::to_value(event).unwrap();
            value["seq"] = (*seq).into();
            serde_json::from_value(value).unwrap()
        })
        .collect();
    let seq = |at: usize| events.get(at).map_or(seqs[seqs.len() - 1] + 1, Event::seq);
    let mut reference = RichText::watch_conversation(None);
    reference.receive([vec![watch_hello(0, 0)], events.clone()].concat());
    assert_eq!(outline(reference.doc()), outline(whole(&generate::conversation::jsonl(&file)).doc()));

    // The snapshot starts anywhere; pages of any size come back while live
    // events keep arriving.
    let mut start = c.below(events.len() + 1);
    let mut live = start + c.below(events.len() - start + 1);
    let mut rich = RichText::watch_conversation(None);
    let id = rich.subscribe();
    rich.view_mut(id).unwrap().1.set_viewport(f64::MAX);
    rich.receive([vec![watch_hello(c.below(3), seq(start))], events[start..live].to_vec()].concat());
    loop {
        let wanted = rich.earlier_wanted(id);
        if live < events.len() && (wanted.is_none() || c.chance(2)) {
            let to = live + 1 + c.below(events.len() - live);
            rich.receive(events[live..to].to_vec());
            live = to;
            continue;
        }
        let Some(before) = wanted else { break };
        assert_eq!(before, seq(start));
        let from = if start == 0 { 0 } else { start - 1 - c.below(start) };
        let page = Page { events: events[from..start].to_vec(), earlier_items: c.below(3) as u64, oldest_seq: seq(from) };
        rich.receive_page(page);
        start = from;
    }
    assert_eq!((start, live), (0, events.len()));
    rich.doc().assert_rows();
    assert_eq!(outline(rich.doc()), outline(reference.doc()));
    assert_eq!(canon(rich.doc()), canon(reference.doc()));
}

// A page may hold a result whose call is further back, whatever it says is
// left.
#[test]
fn a_result_waits_for_its_call_however_many_pages_back_that_is() {
    let of = |lines: &[&str]| lines.iter().map(|l| serde_json::from_str(l).unwrap()).collect::<Vec<Event>>();
    let mut rich = RichText::watch_conversation(None);
    let id = rich.subscribe();
    rich.view_mut(id).unwrap().1.set_viewport(100.0);
    let result =
        r#"{"type":"ToolCallResult","threadId":"t0","seq":900,"toolCallId":"c","messageId":"c-r","status":"ok","content":"4 berths"}"#;
    rich.receive([vec![watch_hello(0, 900)], of(&[result])].concat());
    assert_eq!(rich.earlier_wanted(id), Some(900));
    let text = [
        r#"{"type":"TextMessageStart","threadId":"t0","seq":500,"messageId":"m","role":"assistant"}"#,
        r#"{"type":"TextMessageContent","threadId":"t0","seq":510,"messageId":"m","delta":"Counting."}"#,
        r#"{"type":"TextMessageEnd","threadId":"t0","seq":520,"messageId":"m"}"#,
    ];
    rich.receive_page(Page { events: of(&text), earlier_items: 0, oldest_seq: 500 });
    let call = [
        r#"{"type":"ToolCallStart","threadId":"t0","seq":70,"toolCallId":"c","toolCallName":"Bash","kind":"shell","title":"ls berths"}"#,
        r#"{"type":"ToolCallEnd","threadId":"t0","seq":80,"toolCallId":"c"}"#,
    ];
    rich.receive_page(Page { events: of(&call), earlier_items: 0, oldest_seq: 70 });
    let shown = outline(rich.doc());
    assert!(shown.contains("ls berths") && shown.contains("4 berths"), "{shown}");
    assert_eq!(rich.earlier_wanted(id), Some(70));
    rich.receive_page(Page { events: vec![], earlier_items: 0, oldest_seq: 70 });
    assert_eq!(rich.earlier_wanted(id), None);
}

// A producer serves a subagent's thread as a thread of its own, whose run
// names the call that started it in a thread this stream doesn't carry.
#[test]
fn a_watched_subagent_thread_shows_its_own_items() {
    let hello =
        Event::Hello(conversation_events::Hello { contract: conversation_events::CONTRACT, thread_id: "kid".into(), ..Default::default() });
    let lines = [
        r#"{"type":"RunStarted","threadId":"kid","seq":1,"runId":"r","parent":{"threadId":"main","toolCallId":"c1"}}"#,
        r#"{"type":"ToolCallStart","threadId":"kid","seq":5,"toolCallId":"k1","toolCallName":"commandExecution","kind":"shell","title":"cat gauge.py"}"#,
        r#"{"type":"ToolCallEnd","threadId":"kid","seq":6,"toolCallId":"k1"}"#,
        r#"{"type":"ToolCallResult","threadId":"kid","seq":7,"toolCallId":"k1","messageId":"k1-r","status":"ok","content":"def tide(h)"}"#,
        r#"{"type":"TextMessageStart","threadId":"kid","seq":2,"messageId":"m","role":"assistant"}"#,
        r#"{"type":"TextMessageContent","threadId":"kid","seq":3,"messageId":"m","delta":"It doubles h."}"#,
        r#"{"type":"TextMessageEnd","threadId":"kid","seq":4,"messageId":"m"}"#,
    ];
    let events = lines.iter().map(|l| serde_json::from_str(l).unwrap());
    let mut rich = RichText::watch_conversation(None);
    rich.receive([hello].into_iter().chain(events).collect());
    let shown = outline(rich.doc());
    assert!(shown.contains("It doubles h.") && shown.contains("cat gauge.py"), "{shown}");
    assert!(!shown.contains("Subagent"), "{shown}");
}

// A header estimated at nothing was never measured, as only what a
// Window holds is: one at the very top has to be in it.
#[test]
fn a_conversation_that_opens_with_a_call_windows_its_header() {
    let log = [
        line(HELLO),
        line(r#"{"type":"ToolCallStart","threadId":"t","seq":1,"toolCallId":"c","toolCallName":"Bash","kind":"shell","title":"ls"}"#),
        line(r#"{"type":"ToolCallEnd","threadId":"t","seq":2,"toolCallId":"c"}"#),
        start("m", "assistant"),
        content("m", "Done."),
        end("m"),
    ]
    .concat();
    let mut rich = whole(&log);
    let sub = rich.subscribe();
    let (doc, view) = rich.view_mut(sub).unwrap();
    view.set_viewport(800.0);
    let window = view.window(doc);
    let first = window.entries.first().map(|e| (doc.kind(doc.get(e.key).unwrap()), e.part));
    assert_eq!(first, Some((Kind::Section, Part::Header)));
}

#[test]
fn a_watched_thread_says_whether_it_takes_input_and_how_it_stands() {
    let mut rich = RichText::watch_conversation(None);
    assert!(!rich.conversation_takes_input());
    let capabilities = conversation_events::Capabilities { input: true, ..Default::default() };
    let hello =
        conversation_events::Hello { contract: conversation_events::CONTRACT, capabilities: Some(capabilities), ..Default::default() };
    let status = |seq, value: &str| {
        Event::StateSnapshot(conversation_events::StateSnapshot {
            thread_id: "t0".into(),
            seq,
            key: Some("status".into()),
            media_type: Some("application/json".into()),
            snapshot: value.into(),
        })
    };
    rich.receive(vec![Event::Hello(hello), status(1, "running")]);
    assert!(rich.conversation_takes_input());
    assert_eq!(rich.conversation_status(), Some("running"));
    let delta = conversation_events::StateDelta {
        thread_id: "t0".into(),
        seq: 2,
        key: Some("status".into()),
        delta: vec![serde_json::json!({"op": "replace", "path": "", "value": "requires_action"})],
        ..Default::default()
    };
    rich.receive(vec![Event::StateDelta(delta)]);
    assert_eq!(rich.conversation_status(), Some("requires_action"));
    // A session log's hello offers nothing.
    let mut log = RichText::open_conversation(CONVERSATION);
    assert!(!log.conversation_takes_input());
    assert_eq!(log.conversation_status(), None);
    log.backfill(Duration::ZERO, || Duration::ZERO);
}

fn state(thread: &str, seq: u64, key: &str, media_type: Option<&str>, snapshot: serde_json::Value) -> Event {
    Event::StateSnapshot(conversation_events::StateSnapshot {
        thread_id: thread.into(),
        seq,
        key: Some(key.into()),
        media_type: media_type.map(str::to_owned),
        snapshot,
    })
}

fn listed(rich: &RichText) -> Vec<(String, Option<String>)> {
    rich.conversation_documents().into_iter().map(|d| (d.key.clone(), d.media_type.clone())).collect()
}

// A watched thread's state documents read back with their media types, and
// the revision moves exactly when one is added or changes (#777): a
// generated run of snapshots and patches over a few keys, values and media
// types that collide often, against a map of what each key should hold.
#[hegel::test(test_cases = 200)]
fn state_documents_read_back_and_their_revision_moves_only_on_change(tc: TestCase) {
    use hegel::generators as gs;
    use serde_json::json;
    let keys = ["checklist", "tasks", "x-other"];
    let media = [None, Some("application/json"), Some(conversation_events::CHECKLIST_MEDIA_TYPE)];
    let values = [json!(null), json!([]), json!([{"id": "a", "content": "Read", "status": "completed"}]), json!(["junk"])];
    let mut rich = RichText::watch_conversation(None);
    rich.receive(vec![watch_hello(0, 1)]);
    let mut model: std::collections::BTreeMap<String, (Option<String>, serde_json::Value)> = Default::default();
    let steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(12));
    for seq in 1..=steps as u64 {
        let key = keys[tc.draw(gs::integers::<usize>().max_value(2))];
        let media_type = media[tc.draw(gs::integers::<usize>().max_value(2))];
        let value = values[tc.draw(gs::integers::<usize>().max_value(3))].clone();
        let before = rich.conversation_documents_revision();
        let event = if tc.draw(gs::booleans()) {
            state("t0", seq, key, media_type, value.clone())
        } else {
            Event::StateDelta(conversation_events::StateDelta {
                thread_id: "t0".into(),
                seq,
                key: Some(key.into()),
                media_type: media_type.map(str::to_owned),
                delta: vec![json!({"op": "replace", "path": "", "value": value})],
            })
        };
        let was = model.get(key).cloned();
        let entry = model.entry(key.to_owned()).or_insert((None, json!(null)));
        entry.1 = value;
        if media_type.is_some() {
            entry.0 = media_type.map(str::to_owned);
        }
        let changed = was.as_ref() != Some(entry);
        rich.receive(vec![event]);
        assert_eq!(rich.conversation_documents_revision() != before, changed, "step {seq}");
        let read: Vec<_> =
            rich.conversation_documents().into_iter().map(|d| (d.key.clone(), (d.media_type.clone(), d.value.clone()))).collect();
        assert_eq!(read, model.clone().into_iter().collect::<Vec<_>>());
    }
    // Only the checklist entries this version reads are typed.
    for document in rich.conversation_documents() {
        let items = match document.typed() {
            Typed::Checklist(items) => items.len(),
            Typed::Tasks(tasks) => tasks.len(),
            _ => continue,
        };
        let readable = document.value.as_array().map_or(0, |a| a.iter().filter(|e| e.is_object()).count());
        assert_eq!(items, readable, "{}", document.key);
    }
}

// A subagent's documents in the same log are its own thread's (#692): its
// checklist never stands in for the parent's, and a View of the subagent
// alone shows its own.
#[test]
fn a_subagents_documents_stay_its_own() {
    let run = |thread: &str, parent: Option<&str>| {
        let parent = parent.map(|p| format!(r#","parent":{{"threadId":"{p}","toolCallId":"c"}}"#)).unwrap_or_default();
        line(&format!(r#"{{"type":"RunStarted","threadId":"{thread}","seq":1,"runId":"r-{thread}"{parent}}}"#))
    };
    let checklist = |thread: &str, seq, content: &str| {
        line(&format!(
            r#"{{"type":"StateSnapshot","threadId":"{thread}","seq":{seq},"key":"checklist","mediaType":"{}","snapshot":[{{"id":"1","content":"{content}"}}]}}"#,
            conversation_events::CHECKLIST_MEDIA_TYPE
        ))
    };
    let log = [line(HELLO), run("t", None), checklist("t", 2, "parent"), run("s", Some("t")), checklist("s", 2, "child")].concat();
    let content = |rich: &RichText| match rich.conversation_documents().first().map(|d| d.typed().clone()) {
        Some(Typed::Checklist(items)) => items[0].content.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(content(&whole(&log)), "parent");
    assert_eq!(content(&RichText::open_thread(&log, "s")), "child");
    assert_eq!(listed(&whole(&log)), [("checklist".into(), Some(conversation_events::CHECKLIST_MEDIA_TYPE.into()))]);
}

// Backfill reads older lines after newer ones, so a delta can be read
// before the snapshot it patches: each document still ends as its lines
// fold in order. Generated: snapshots and whole or nested patches over two
// keys, spaced by message lines so backfill's steps split them, read from
// tails and steps of several sizes.
#[hegel::test(test_cases = 200)]
fn backfill_folds_each_document_as_its_lines_read_in_order(tc: TestCase) {
    use hegel::generators as gs;
    use serde_json::json;
    let mut lines = vec![line(HELLO)];
    let mut folded: std::collections::BTreeMap<&str, serde_json::Value> = Default::default();
    let events = tc.draw(gs::integers::<u64>().min_value(1).max_value(12));
    for seq in 1..=events {
        for filler in 0..tc.draw(gs::integers::<u64>().max_value(40)) {
            lines.push(start(&format!("m{seq}-{filler}"), "assistant"));
        }
        let key = tc.draw(gs::sampled_from(&["checklist", "note"][..]));
        let (n, done) = (tc.draw(gs::integers::<u64>().max_value(3)), tc.draw(gs::booleans()));
        let document = folded.entry(key).or_insert(json!(null));
        let event = match tc.draw(gs::integers::<u8>().max_value(3)) {
            0 => {
                *document = json!({"n": n, "done": done});
                json!({"type": "StateSnapshot", "threadId": "t", "seq": seq, "key": key, "snapshot": document})
            }
            kind => {
                let op = match kind {
                    1 => json!({"op": "replace", "path": "/done", "value": done}),
                    2 => json!({"op": "replace", "path": "/n", "value": n}),
                    _ => json!({"op": "replace", "path": "", "value": {"n": n}}),
                };
                conversation_events::patch(document, &op);
                json!({"type": "StateDelta", "threadId": "t", "seq": seq, "key": key, "delta": [op]})
            }
        };
        lines.push(line(&event.to_string()));
    }
    let tail_items = tc.draw(gs::integers::<usize>().min_value(1).max_value(4));
    let step = tc.draw(gs::sampled_from(&[64, 512, 1 << 16][..]));
    let tuning = Tuning { tail_items, tail_bytes: 1, step: Some(step) };
    let mut rich = RichText::tuned_conversation(&lines.concat(), RING_CAPACITY, tuning);
    while rich.backfill(Duration::from_secs(1), || Duration::ZERO) > 0 {}
    let read: Vec<_> = rich.conversation_documents().into_iter().map(|d| (d.key.clone(), d.value.clone())).collect();
    assert_eq!(read, folded.into_iter().map(|(key, value)| (key.to_owned(), value)).collect::<Vec<_>>());
}

/// Each Section's kind and its header's name and title, in order.
fn headings(doc: &Tree) -> Vec<(SectionKind, String, String)> {
    doc.preorder()
        .into_iter()
        .filter_map(|id| match doc.detail(id) {
            Detail::Section { section, name, title, .. } => Some((*section, name.clone(), title.clone())),
            _ => None,
        })
        .collect()
}

fn origin_message(id: &str, seq: u64, origin: &str, text: &str) -> Vec<u8> {
    let text = serde_json::to_string(text).unwrap();
    [
        line(&format!(r#"{{"type":"TextMessageStart","threadId":"t","seq":{seq},"messageId":"{id}","role":"system","origin":{origin}}}"#)),
        line(&format!(r#"{{"type":"TextMessageContent","threadId":"t","seq":{},"messageId":"{id}","delta":{text}}}"#, seq + 1)),
        line(&format!(r#"{{"type":"TextMessageEnd","threadId":"t","seq":{},"messageId":"{id}"}}"#, seq + 2)),
    ]
    .concat()
}

#[test]
fn a_message_from_anyone_but_the_user_shows_its_sender() {
    let log = [
        line(HELLO),
        origin_message("p", 10, r#"{"kind":"peer","from":"sess-reviewer","name":"reviewer"}"#, "Look at the parser."),
        origin_message("c", 20, r#"{"kind":"coordinator"}"#, "Split the work."),
        origin_message("o", 30, r#"{"kind":"orchestrator","from":"lead"}"#, "Ship it."),
        origin_message("h", 40, r#"{"kind":"harness","tag":"system-reminder"}"#, "CI passed."),
        origin_message("b", 50, r#"{"kind":"harness"}"#, "Continue."),
        origin_message("n", 60, r#"{"kind":"task-notification","toolCallId":"x"}"#, "Tests passed."),
        origin_message("u", 70, r#"{"kind":"human"}"#, "Thanks."),
    ]
    .concat();
    let rich = whole(&log);
    let shown: Vec<(SectionKind, String)> = headings(rich.doc()).into_iter().map(|(s, name, _)| (s, name)).collect();
    let expected = [
        (SectionKind::Message, "reviewer"),
        (SectionKind::Message, "coordinator"),
        (SectionKind::Message, "lead"),
        (SectionKind::Notice, "system-reminder"),
        (SectionKind::Notice, "harness"),
        (SectionKind::Notice, "task notification"),
    ];
    assert_eq!(shown, expected.map(|(s, n)| (s, n.to_owned())));
    let shown = outline(rich.doc());
    assert!(shown.contains("Look at the parser.") && shown.contains("Thanks."), "{shown}");
    assert_eq!(rich.doc().preorder().into_iter().filter(|&id| rich.doc().kind(id) == Kind::Turn).count(), 1, "{shown}");
}

fn command_line(seq: u64, value: &str) -> Vec<u8> {
    line(&format!(r#"{{"type":"Custom","threadId":"t","seq":{seq},"name":"command","value":{value}}}"#))
}

const INVOKED: &str =
    r#"{"name":"review","args":"the parser","body":"<command-name>/review</command-name>\n<command-args>the parser</command-args>"}"#;
const EXPANDED: &str = r#"{"name":"review","body":"Review the named change for bugs."}"#;

#[test]
fn a_command_shows_its_line_with_its_expansion_inside() {
    let log = [line(HELLO), command_line(13, INVOKED), command_line(14, EXPANDED)].concat();
    let rich = whole(&log);
    let shown = outline(rich.doc());
    assert_eq!(headings(rich.doc()), [(SectionKind::Command, "review".into(), "/review the parser".into())], "{shown}");
    assert!(shown.contains("Review the named change for bugs."), "{shown}");
    assert!(!shown.contains("command-name"), "{shown}");
}

#[test]
fn a_command_read_after_its_expansion_is_the_same_item() {
    let events = |order: [&str; 2]| -> Vec<Event> {
        let seq = |v: &str| if v == INVOKED { 13 } else { 14 };
        let hello = r#"{"type":"Hello","contract":2,"threadId":"t"}"#;
        [hello.to_owned()]
            .into_iter()
            .chain(order.map(|v| format!(r#"{{"type":"Custom","threadId":"t","seq":{},"name":"command","value":{v}}}"#, seq(v))))
            .map(|l| serde_json::from_str(&l).unwrap())
            .collect()
    };
    let mut forward = RichText::watch_conversation(None);
    forward.receive(events([INVOKED, EXPANDED]));
    let mut backward = RichText::watch_conversation(None);
    backward.receive(events([EXPANDED, INVOKED]));
    assert_eq!(canon(forward.doc()), canon(backward.doc()));
    assert_eq!(headings(backward.doc()).len(), 1);
}

#[test]
fn a_skill_a_call_loaded_shows_inside_the_call() {
    let log = [
        line(HELLO),
        line(r#"{"type":"ToolCallStart","threadId":"t","seq":15,"toolCallId":"s","toolCallName":"Skill","title":"testing"}"#),
        line(r#"{"type":"ToolCallEnd","threadId":"t","seq":17,"toolCallId":"s"}"#),
        command_line(19, r#"{"name":"testing","toolCallId":"s","body":"State the behaviour first."}"#),
    ]
    .concat();
    let rich = whole(&log);
    let doc = rich.doc();
    let call = doc.get(Key::named(&["t", "tool", "s"])).unwrap();
    let inside: Vec<_> =
        doc.children(call).filter(|&c| matches!(doc.detail(c), Detail::Section { section: SectionKind::Command, .. })).collect();
    assert_eq!(inside.len(), 1, "{}", outline(doc));
    assert!(outline(doc).contains("State the behaviour first."));
}

#[test]
fn an_image_leaves_a_placeholder_in_its_message_or_call() {
    let log = [
        line(HELLO),
        start("m", "user"),
        content("m", "What is this?"),
        end("m"),
        line(r#"{"type":"Custom","threadId":"t","seq":5,"name":"image","value":{"messageId":"m","mediaType":"image/png","data":"AAAA"}}"#),
        line(r#"{"type":"ToolCallStart","threadId":"t","seq":10,"toolCallId":"shot","toolCallName":"screenshot","kind":"mcp"}"#),
        line(r#"{"type":"ToolCallEnd","threadId":"t","seq":12,"toolCallId":"shot"}"#),
        line(r#"{"type":"Custom","threadId":"t","seq":14,"name":"image","value":{"toolCallId":"shot","mediaType":"image/jpeg","data":"AAAA"}}"#),
    ]
    .concat();
    let rich = whole(&log);
    let doc = rich.doc();
    let shown = outline(doc);
    assert!(shown.contains("A png image, not shown"), "{shown}");
    let call = doc.get(Key::named(&["t", "tool", "shot"])).unwrap();
    assert!(doc.children(call).any(|c| doc.text(c) == "A jpeg image, not shown"), "{shown}");
}

#[test]
fn a_compaction_divider_says_how_and_from_what_and_folds_its_summary() {
    let compaction =
        |seq: u64, value: &str| line(&format!(r#"{{"type":"Custom","threadId":"t","seq":{seq},"name":"compaction","value":{value}}}"#));
    let log = [
        line(HELLO),
        compaction(8, r#"{"trigger":"auto","preTokens":150000,"summary":"Refactoring the parser."}"#),
        compaction(9, r#"{}"#),
    ]
    .concat();
    let rich = whole(&log);
    let doc = rich.doc();
    let dividers: Vec<&str> = doc.preorder().into_iter().filter(|&id| doc.kind(id) == Kind::Divider).map(|id| doc.text(id)).collect();
    assert_eq!(dividers, ["compaction: automatic, 150k tokens before", "compaction"]);
    assert_eq!(headings(doc), [(SectionKind::Notice, "Summary".into(), String::new())]);
    assert!(outline(doc).contains("Refactoring the parser."));
}

#[test]
fn a_headed_message_drops_the_element_that_wraps_all_of_it() {
    let wrapped = r#"<cross-session-message from="reviewer">Look at the parser.</cross-session-message>"#;
    let log = [
        line(HELLO),
        origin_message("p", 10, r#"{"kind":"peer","name":"reviewer"}"#, wrapped),
        origin_message("h", 20, r#"{"kind":"harness","tag":"system-reminder"}"#, "<system-reminder>\nCI passed.\n</system-reminder>"),
        start("u", "user"),
        content("u", "<b>bold</b>"),
        end("u"),
    ]
    .concat();
    let shown = outline(whole(&log).doc());
    assert!(shown.contains(r#"Paragraph "Look at the parser.""#) && shown.contains(r#"Paragraph "CI passed.""#), "{shown}");
    assert!(shown.contains("<b>bold</b>"), "{shown}");
}
