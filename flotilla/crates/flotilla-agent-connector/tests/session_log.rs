use flotilla_agent_connector::{identify, log_set, LogFilePattern, LogRole, PromptFate, PromptRecord, StreamKey, ThreadId};
use hegel::generators as gs;

fn thread_id() -> hegel::generators::RegexGenerator {
    gs::from_regex("[a-z0-9][a-z0-9-]{0,40}").fullmatch(true)
}

fn key(harness: &str, thread: &str) -> StreamKey {
    StreamKey::new(harness, ThreadId::new(thread).expect("a thread id")).expect("a stream key")
}

// Chunk keys parse back to their generation and sequence, sit under their generation's prefix
// (which a listing returns without its last `/`), list in (generation, sequence) order, and are
// never read as another thread's chunks.
#[hegel::test]
fn chunk_keys_parse_back_and_list_in_order(tc: hegel::TestCase) {
    let thread: String = tc.draw(thread_id());
    let other: String = tc.draw(thread_id());
    let stream = key("codex", &thread);
    let chunks: Vec<(u64, u64)> = tc.draw(gs::vecs(gs::tuples!(gs::integers::<u64>(), gs::integers::<u64>())).max_size(8));

    let mut keys: Vec<String> = chunks.iter().map(|(generation, seq)| stream.chunk(*generation, *seq)).collect();
    for (key, chunk) in keys.iter().zip(&chunks) {
        assert!(key.starts_with(&format!("sessions/codex/{thread}/")));
        assert_eq!(stream.parse_chunk(key), Some(*chunk));
        assert!(key.starts_with(&stream.generation(chunk.0)));
        assert_eq!(stream.parse_generation(key), Some(chunk.0));
        assert_eq!(stream.parse_generation(stream.generation(chunk.0).trim_end_matches('/')), Some(chunk.0));
        if other != thread {
            assert_eq!(key_of(&other).parse_chunk(key), None);
        }
    }
    keys.sort();
    let mut ordered = chunks.clone();
    ordered.sort();
    assert_eq!(keys.iter().map(|key| stream.parse_chunk(key).unwrap()).collect::<Vec<_>>(), ordered);
}

fn key_of(thread: &str) -> StreamKey {
    key("codex", thread)
}

// What cannot be a store-key segment or a resume argument is refused: an empty id, a path
// separator, a leading `-`.
#[test]
fn a_thread_id_is_one_safe_segment() {
    for refused in ["", "a/b", "-a", "a.b", "..", "a b"] {
        assert!(ThreadId::new(refused).is_err(), "{refused:?} was accepted");
    }
    // OpenCode's (#5758).
    let stream = key("opencode", "ses_d3de30274ffeXyZ");
    assert_eq!(stream.prefix(), "sessions/opencode/ses_d3de30274ffeXyZ/");
    assert_eq!(stream.parse_chunk(&stream.chunk(1, 2)), Some((1, 2)));
    assert!(StreamKey::new("claude/code", ThreadId::new("a").unwrap()).is_err());
}

const FILES: &[LogFilePattern] = &[
    LogFilePattern { role: LogRole::Transcript, pattern: "sessions/????/??/??/rollout-????-??-??T??-??-??-{thread}.jsonl" },
    LogFilePattern { role: LogRole::Transcript, pattern: "sessions/????/??/??/rollout-????-??-??T??-??-??-{thread}_*.jsonl" },
    LogFilePattern { role: LogRole::Sidecar, pattern: "projects/*/{thread}/subagents/*" },
];

// A path made from a pattern is identified as the thread it was made for, with the pattern's
// role, and the thread's log set holds it and no other thread's file. `{thread}` stops at the
// first character a thread id cannot hold, so `<thread>_<more>` is the second pattern's.
#[hegel::test]
fn a_path_identifies_its_thread_and_role(tc: hegel::TestCase) {
    let thread: String = tc.draw(thread_id());
    let other: String = tc.draw(thread_id());
    tc.assume(other != thread);
    let stamp = "2026-12-01T20-16-22";
    let suffix: String = tc.draw(gs::from_regex("[a-z0-9-]{1,12}").fullmatch(true));
    let slug: String = tc.draw(gs::from_regex("[a-z0-9_.-]{1,20}").fullmatch(true));
    let paths = vec![
        format!("sessions/2026/12/01/rollout-{stamp}-{thread}.jsonl"),
        format!("sessions/2026/12/01/rollout-{stamp}-{thread}_{suffix}.jsonl"),
        format!("projects/{slug}/{thread}/subagents/agent-{suffix}.jsonl"),
        format!("sessions/2026/12/01/rollout-{stamp}-{other}.jsonl"),
        format!("projects/{slug}/{thread}.jsonl"),
        "config.toml".to_owned(),
    ];
    let thread = ThreadId::new(thread).unwrap();

    assert_eq!(identify(FILES, &paths[0]), Some((thread.clone(), LogRole::Transcript)));
    assert_eq!(identify(FILES, &paths[1]), Some((thread.clone(), LogRole::Transcript)));
    assert_eq!(identify(FILES, &paths[2]), Some((thread.clone(), LogRole::Sidecar)));
    assert_eq!(identify(FILES, &paths[4]), None);
    assert_eq!(identify(FILES, &paths[5]), None);
    assert_eq!(
        log_set(FILES, &thread, &paths),
        vec![(paths[0].clone(), LogRole::Transcript), (paths[1].clone(), LogRole::Transcript), (paths[2].clone(), LogRole::Sidecar)]
    );
}

// OpenCode's ids have a `_`, and keep it where a pattern takes the whole id (#6072).
#[test]
fn a_whole_id_keeps_its_underscore() {
    let files = [LogFilePattern { role: LogRole::Transcript, pattern: "conversations/{thread_id}.jsonl" }];
    let thread = ThreadId::new("ses_d3de30274ffeXyZ").unwrap();
    assert_eq!(identify(&files, "conversations/ses_d3de30274ffeXyZ.jsonl"), Some((thread, LogRole::Transcript)));
    assert_eq!(identify(&files, "conversations/ses_d3de.30274ffeXyZ.jsonl"), None);
}

// Whichever of some texts were typed joined as one prompt, a transcript's record of it names texts
// that join, in order, to that prompt, though they repeat and prefix one another; and it names none
// where the prompt holds anything more. The two letters make both collisions common.
#[hegel::test]
fn a_prompt_names_the_texts_it_joins(tc: hegel::TestCase) {
    let texts: Vec<String> = tc.draw(gs::vecs(gs::from_regex("[ab]{1,3}").fullmatch(true)).min_size(1).max_size(6));
    let picks: Vec<bool> = tc.draw(gs::vecs(gs::booleans()).min_size(6).max_size(6));
    let typed: Vec<&str> = texts.iter().zip(&picks).filter(|(_, picked)| **picked).map(|(text, _)| text.as_str()).collect();
    let record = |text: String| PromptRecord { fate: PromptFate::Queued, text: Some(text), at: None, id: None };

    let named = record(typed.join("\n\n")).joins(&texts);
    assert_eq!(named.is_some(), !typed.is_empty());
    if let Some(named) = named {
        assert!(named.is_sorted_by(|a, b| a < b), "{named:?}");
        assert_eq!(named.iter().map(|index| texts[*index].as_str()).collect::<String>(), typed.concat());
    }
    assert_eq!(record(format!("{}c", typed.concat())).joins(&texts), None);
}
