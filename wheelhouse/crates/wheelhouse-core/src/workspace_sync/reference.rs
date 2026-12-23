//! A test-only transcription of the native store's sync of a changed
//! workspace, which [`Sidebar::sync_workspace`](crate::Sidebar) took over
//! (flotilla#5058), so the core's can be compared with it (tests.rs). Each
//! rule cites the C it transcribes, at `9ea76d735`
//! (`uishell_workspace_store.c`). It goes once the native store has been on
//! the core's for a release.
use crate::slots::SlotInfo;
use crate::suggested_layout::{CleatTransport, CommandLine, Content, LocalRecipe, RebindPolicy, ViewSpec};

/// What the C did for one tab (`uishell_store_sync_owner`, 3417–3466).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Did {
    /// The View showed no spec: nothing.
    Skip,
    Pin,
    /// Marked following, nothing set.
    Follow,
    /// Marked not following, nothing set.
    Keep,
    /// Marked not following, and the slot set to this, with this policy.
    Set(ViewSpec, RebindPolicy),
}

/// The C's per-tab decision. `view` is the View's spec as
/// `uishell_store_spec_from_view` read it, `None` when it read none.
pub(crate) fn sync_tab(
    slot: Option<&SlotInfo>,
    view: Option<&ViewSpec>,
    docked: bool,
    overridden: bool,
    socket: &dyn Fn(&str, &str) -> String,
) -> Did {
    let Some(view) = view else { return Did::Skip };
    if let Some(slot) = slot {
        if matches!(slot.spec.content, Content::HostDocument { .. }) && !docked {
            return Did::Pin;
        }
    }
    let mut follows = slot.is_some_and(|slot| {
        (slot.in_baseline && !slot.detached)
            || matches!(slot.spec.content, Content::ProviderFacet { .. } | Content::HostDocument { .. } | Content::Selection { .. })
    });
    if follows && overridden {
        follows = false;
    }
    if follows {
        return Did::Follow;
    }
    if let Some(slot) = slot {
        if flat(view, socket) == flat(&slot.spec, socket) {
            return Did::Keep;
        }
    }
    Did::Set(core_spec(view, slot.map(|slot| &slot.spec)), slot.map_or(RebindPolicy::Replace, |slot| slot.rebind))
}

/// `UIShell_ViewSpec`, the flat spec the C compared
/// (`uishell_store_spec_match`, 745–760): a command as its line, with no
/// role, a presentation as text (empty for none). The Cleat socket is left
/// out: the core keeps none, and the C compared a computed one against the
/// View's.
#[derive(Debug, PartialEq)]
struct Flat {
    content: &'static str,
    fields: Vec<String>,
    has_cwd: bool,
    presentation: String,
}

fn flat(spec: &ViewSpec, socket: &dyn Fn(&str, &str) -> String) -> Flat {
    let (content, fields, has_cwd): (_, Vec<&str>, _) = match &spec.content {
        Content::ProviderFacet { entity, facet } => ("facet", vec![&entity.provider, &entity.kind, &entity.id, facet], false),
        Content::HostDocument { relative_to, key } => ("host-document", vec![relative_to, key], false),
        Content::Local(LocalRecipe::Command { line, cwd }) => {
            let line = match line {
                CommandLine::Shell(line) => line.clone(),
                CommandLine::Argv(argv) => command_line(argv),
            };
            return Flat {
                content: "command",
                fields: vec![line, cwd.clone().unwrap_or_default()],
                has_cwd: cwd.is_some(),
                presentation: spec.presentation.clone().unwrap_or_default(),
            };
        }
        Content::Selection { of } => ("selection", vec![of], false),
        Content::Local(LocalRecipe::Text { markdown }) => ("text", vec![markdown], false),
        Content::Local(LocalRecipe::File { path }) => ("file", vec![path], false),
        Content::Local(LocalRecipe::Url { url }) => ("url", vec![url], false),
        Content::Local(LocalRecipe::Jackstay { launcher, endpoint }) => ("jackstay", vec![launcher, endpoint], false),
        Content::Local(LocalRecipe::CleatBinding { scope, name, session }) => ("cleat", vec![scope, name, session], false),
        Content::Local(LocalRecipe::AgentBinding { scope, name, thread }) => {
            return Flat {
                content: "agent",
                fields: vec![String::new(), String::new(), socket(scope, name), thread.clone()],
                has_cwd: false,
                presentation: spec.presentation.clone().unwrap_or_default(),
            };
        }
        Content::Local(LocalRecipe::AgentBindingDocument { scope, name, thread, key }) => {
            return Flat {
                content: "agent-document",
                fields: vec![String::new(), String::new(), socket(scope, name), thread.clone(), key.clone()],
                has_cwd: false,
                presentation: spec.presentation.clone().unwrap_or_default(),
            };
        }
        Content::Local(LocalRecipe::AgentSession { transport, host, endpoint, thread }) => {
            let transport = match transport {
                CleatTransport::Local => "",
                CleatTransport::Ssh => "ssh",
            };
            ("agent", vec![transport, host, endpoint, thread], false)
        }
        Content::Local(LocalRecipe::AgentDocument { transport, host, endpoint, thread, key }) => {
            let transport = match transport {
                CleatTransport::Local => "",
                CleatTransport::Ssh => "ssh",
            };
            ("agent-document", vec![transport, host, endpoint, thread, key], false)
        }
    };
    Flat {
        content,
        fields: fields.into_iter().map(str::to_owned).collect(),
        has_cwd,
        presentation: spec.presentation.clone().unwrap_or_default(),
    }
}

/// `uishell_store_core_spec` (703–743): the View's spec, but a command
/// whose line is still that of the slot's argv keeps the argv. The
/// presentation is sent only when not empty.
fn core_spec(view: &ViewSpec, was: Option<&ViewSpec>) -> ViewSpec {
    let mut spec = ViewSpec { presentation: view.presentation.clone().filter(|p| !p.is_empty()), role: None, ..view.clone() };
    if let (
        Content::Local(LocalRecipe::Command { line: line @ CommandLine::Shell(_), .. }),
        Some(ViewSpec { content: Content::Local(LocalRecipe::Command { line: CommandLine::Argv(argv), .. }), .. }),
    ) = (&mut spec.content, was)
    {
        if !argv.is_empty() && matches!(line, CommandLine::Shell(shell) if *shell == command_line(argv)) {
            *line = CommandLine::Argv(argv.clone());
        }
    }
    spec
}

/// `uishell_store_command_line` (600–660): the line this host runs. Its
/// Windows branch is [`windows_word`]'s rule, which has its own test.
///
/// [`windows_word`]: crate::suggested_layout::windows_word
pub(crate) fn command_line(argv: &[String]) -> String {
    #[cfg(windows)]
    return argv.iter().map(|word| crate::suggested_layout::windows_word(word)).collect::<Vec<_>>().join(" ");
    #[cfg(not(windows))]
    posix_command_line(argv)
}

/// `uishell_store_command_line`, POSIX: an argument of only
/// letters, digits and `_-+=@%:,./` as it is, any other single-quoted with
/// each `'` as `'\''`, joined by spaces.
pub(crate) fn posix_command_line(argv: &[String]) -> String {
    let mut parts = Vec::new();
    for arg in argv {
        let plain = !arg.is_empty() && arg.bytes().all(|c| c.is_ascii_alphabetic() || c.is_ascii_digit() || b"_-+=@%:,./".contains(&c));
        if plain {
            parts.push(arg.clone());
            continue;
        }
        let mut out = String::from("'");
        let mut start = 0;
        for (j, c) in arg.char_indices().chain([(arg.len(), '\0')]) {
            if j < arg.len() && c != '\'' {
                continue;
            }
            out.push_str(&arg[start..j]);
            if j < arg.len() {
                out.push_str("'\\''");
            }
            start = j + 1;
        }
        out.push('\'');
        parts.push(out);
    }
    parts.join(" ")
}
