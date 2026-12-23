use hegel::generators as gs;
use hegel::TestCase;

use super::reference::{self, Did};
use super::*;
use crate::suggested_layout::{posix_word, windows_word};
use crate::EntityRef;

fn socket(scope: &str, name: &str) -> Option<String> {
    Some(format!("/run/tender/{scope}/{name}"))
}

fn text(tc: &TestCase) -> String {
    tc.draw(gs::sampled_from(&["", "a", "a b", "it's", "x/y", "-n", "$HOME"])).to_string()
}

fn draw_content(tc: &TestCase) -> Content {
    let local = |recipe| Content::Local(recipe);
    match tc.draw(gs::integers::<u8>().max_value(11)) {
        0 => Content::ProviderFacet { entity: EntityRef::new(text(tc), "vessel", text(tc)), facet: text(tc) },
        1 => Content::HostDocument { relative_to: text(tc), key: text(tc) },
        2 => local(LocalRecipe::Command { line: CommandLine::Shell(text(tc)), cwd: tc.draw(gs::booleans()).then(|| text(tc)) }),
        3 => {
            let argv = (0..tc.draw(gs::integers::<usize>().max_value(3))).map(|_| text(tc)).collect();
            local(LocalRecipe::Command { line: CommandLine::Argv(argv), cwd: tc.draw(gs::booleans()).then(|| text(tc)) })
        }
        4 => local(LocalRecipe::File { path: text(tc) }),
        5 => local(LocalRecipe::Url { url: text(tc) }),
        6 => local(LocalRecipe::CleatBinding { scope: text(tc), name: text(tc), session: text(tc) }),
        7 => local(LocalRecipe::AgentSession {
            transport: if tc.draw(gs::booleans()) { CleatTransport::Ssh } else { CleatTransport::Local },
            host: text(tc),
            endpoint: text(tc),
            thread: text(tc),
        }),
        8 => local(LocalRecipe::AgentBinding { scope: text(tc), name: text(tc), thread: text(tc) }),
        9 => Content::Selection { of: text(tc) },
        10 => local(LocalRecipe::Text { markdown: text(tc) }),
        _ => local(LocalRecipe::AgentBindingDocument { scope: text(tc), name: text(tc), thread: text(tc), key: text(tc) }),
    }
}

fn draw_slot(tc: &TestCase) -> SlotInfo {
    SlotInfo {
        key: "k".into(),
        spec: ViewSpec {
            content: draw_content(tc),
            presentation: tc.draw(gs::sampled_from(&[None, Some(""), Some("terminal")])).map(str::to_owned),
            role: tc.draw(gs::booleans()).then(|| "agent".to_owned()),
        },
        rebind: tc.draw(gs::sampled_from(&[RebindPolicy::Replace, RebindPolicy::KeepPrevious, RebindPolicy::Ask])),
        in_baseline: tc.draw(gs::booleans()),
        detached: tc.draw(gs::booleans()),
        flags: 0,
    }
}

/// A View's spec as the host reads it: often the slot's own as a View
/// shows it (a command as its line, a binding as a session), else any.
/// Never a role, nor an empty presentation: the host sends neither.
fn draw_view(tc: &TestCase, slot: &SlotInfo) -> ViewSpec {
    let presentation = tc.draw(gs::sampled_from(&[None, Some("terminal")])).map(str::to_owned);
    if !tc.draw(gs::booleans()) {
        return ViewSpec { content: draw_content(tc), presentation, role: None };
    }
    let content = match &slot.spec.content {
        Content::Local(LocalRecipe::Command { line: CommandLine::Argv(argv), cwd }) => {
            Content::Local(LocalRecipe::Command { line: CommandLine::Shell(reference::command_line(argv)), cwd: cwd.clone() })
        }
        Content::Local(LocalRecipe::AgentBinding { scope, name, thread }) => Content::Local(LocalRecipe::AgentSession {
            transport: CleatTransport::Local,
            host: String::new(),
            endpoint: socket(scope, name).unwrap(),
            thread: thread.clone(),
        }),
        content => content.clone(),
    };
    ViewSpec { content, presentation: slot.spec.presentation.clone().filter(|p| !p.is_empty()), role: None }
}

fn did(edit: Edit, slot: Option<&SlotInfo>) -> Did {
    match edit {
        Edit::Pin => Did::Pin,
        Edit::Follow => Did::Follow,
        Edit::Keep => Did::Keep,
        // As set_slot sets it.
        Edit::Set(spec, rebind) => Did::Set(
            match slot {
                Some(slot) => keeping_argv(spec.unwrap(), &slot.spec),
                None => spec.unwrap(),
            },
            rebind,
        ),
    }
}

#[hegel::test(test_cases = 500)]
fn each_tab_does_what_the_store_did(tc: TestCase) {
    let slot = tc.draw(gs::booleans()).then(|| draw_slot(&tc));
    let view = draw_view(&tc, slot.as_ref().unwrap_or(&draw_slot(&tc)));
    let shows = tc.draw(gs::booleans());
    let (docked, overridden) = (tc.draw(gs::booleans()), tc.draw(gs::booleans()));
    let tab = SyncTab { key: "k".into(), spec: shows.then(|| Ok(view.clone())), docked, overridden };
    let expected = reference::sync_tab(slot.as_ref(), shows.then_some(&view), docked, overridden, &|s, n| socket(s, n).unwrap());
    let got = match &tab.spec {
        None => Did::Skip,
        Some(spec) => did(edit(slot.as_ref(), &tab, spec, &socket), slot.as_ref()),
    };
    assert_eq!(got, expected);
}

#[hegel::test(test_cases = 500)]
fn a_command_line_is_the_one_the_store_made(tc: TestCase) {
    let words = ["", "a", "a b", "it's", "''", "x/y", "-n", "$HOME", "a\tb", "é", "_-+=@%:,./"];
    let argv: Vec<String> =
        (0..tc.draw(gs::integers::<usize>().max_value(4))).map(|_| tc.draw(gs::sampled_from(&words)).to_string()).collect();
    assert_eq!(argv.iter().map(|word| posix_word(word)).collect::<Vec<_>>().join(" "), reference::posix_command_line(&argv));
}

#[test]
fn a_windows_word_is_quoted_for_the_c_runtime_and_escaped_for_cmd() {
    assert_eq!(windows_word("plain"), "plain");
    assert_eq!(windows_word(""), "^\"^\"");
    assert_eq!(windows_word("a b"), "^\"a b^\"");
    assert_eq!(windows_word(r#"say "hi""#), r#"^"say \^"hi\^"^""#);
    assert_eq!(windows_word(r"dir\"), r"dir\");
    assert_eq!(windows_word(r"a b\"), r#"^"a b\\^""#);
    assert_eq!(windows_word("50%|x"), "50^%^|x");
}
