//! Every built-in prompt flotilla writes for an agent, as templates in one minijinja environment:
//! the crew brief's role templates and the sentences they share, the sections appended to a brief
//! (charter, work context, address book), and the turn, stall, nudge and hold texts the crew code
//! delivers. Rust gathers the values; the templates hold the words.
//!
//! The environment keeps minijinja's defaults (no `trim_blocks`, no `keep_trailing_newline`):
//! user brief overrides `{% extends %}` the built-in brief templates by name and were written
//! against those defaults.
use std::sync::LazyLock;

use flotilla_resources::{turn_header, MessageRelation};
use minijinja::Environment;
use serde::Serialize;

pub(crate) const CREW: &str = "builtin/crew.md";
pub(crate) const INTERACTIVE_SESSION: &str = "builtin/interactive-session.md";
pub(crate) const DIFF_REVIEW: &str = "builtin/diff-review.md";
pub(crate) const SHEPHERD: &str = "builtin/shepherd.md";
pub(crate) const TASK: &str = "builtin/task.md";
pub(crate) const CONVERSATION: &str = "builtin/conversation.md";
pub(crate) const FORK_STANCE: &str = include_str!("prompts/brief/fork-stance.md");

/// The appended brief sections.
pub(crate) const CHARTER: &str = "prompts/charter.md";
pub(crate) const WORK_CONTEXT: &str = "prompts/work-context.md";
const ADDRESS_BOOK: &str = "prompts/address-book.md";

/// The turn firing context a turn-delivery rule's brief carries.
pub const TURN_FIRING_CONTEXT: &str = "prompts/turn-firing-context.md";
/// The turn asking a conflicting pull request's crew to rebase.
pub const TURN_CONFLICT: &str = "prompts/turn-conflict.md";
/// The request to supervise a stalled crew.
pub const STALL_SUPERVISION: &str = "prompts/stall-supervision.md";
/// A supervisor's escalation of a stall, ahead of its supervision request.
pub const STALL_ESCALATION: &str = "prompts/stall-escalation.md";
/// The nudge naming what an idle seat owes.
pub const OWED_DELIVERABLES: &str = "prompts/owed-deliverables.md";
/// The notice to a crew whose automatic turns are held.
pub const HOLD_NOTICE: &str = "prompts/hold-notice.md";
/// The notice to a crew whose program was started again on the conversation that has its brief.
pub const RESTART_NOTICE: &str = "prompts/restart-notice.md";
/// The signal to a supervisor that automatic turn delivery is held.
pub const HOLD_SIGNAL: &str = "prompts/hold-signal.md";

const TEMPLATES: &[(&str, &str)] = &[
    ("builtin/partials.md", include_str!("prompts/partials.md")),
    (CREW, include_str!("prompts/brief/crew.md")),
    (INTERACTIVE_SESSION, include_str!("prompts/brief/interactive-session.md")),
    (DIFF_REVIEW, include_str!("prompts/brief/diff-review.md")),
    (SHEPHERD, include_str!("prompts/brief/shepherd.md")),
    (TASK, include_str!("prompts/brief/task.md")),
    (CONVERSATION, include_str!("prompts/brief/conversation.md")),
    (CHARTER, include_str!("prompts/charter.md")),
    (WORK_CONTEXT, include_str!("prompts/work-context.md")),
    (ADDRESS_BOOK, include_str!("prompts/address-book.md")),
    (TURN_FIRING_CONTEXT, include_str!("prompts/turn-firing-context.md")),
    (TURN_CONFLICT, include_str!("prompts/turn-conflict.md")),
    (STALL_SUPERVISION, include_str!("prompts/stall-supervision.md")),
    (STALL_ESCALATION, include_str!("prompts/stall-escalation.md")),
    (OWED_DELIVERABLES, include_str!("prompts/owed-deliverables.md")),
    (HOLD_NOTICE, include_str!("prompts/hold-notice.md")),
    (HOLD_SIGNAL, include_str!("prompts/hold-signal.md")),
    (RESTART_NOTICE, include_str!("prompts/restart-notice.md")),
];

static BUILTIN: LazyLock<Environment<'static>> = LazyLock::new(|| {
    let mut env = Environment::new();
    // Demote only the document title; preserve the fenced artifact heading verbatim.
    env.add_global(
        "decision_ledger_guidance",
        include_str!("../../../docs/agents/decision-ledger.md").replacen("# Decision ledger\n", "### Ledger template and guidance\n", 1),
    );
    env.add_global(
        "turn_header",
        minijinja::context! {
            open => turn_header::OPEN,
            fact_separator => turn_header::FACT_SEPARATOR,
            system_sender => turn_header::SYSTEM_SENDER,
            operator_sender => turn_header::OPERATOR_SENDER,
            named_operator_prefix => turn_header::NAMED_OPERATOR_PREFIX,
            subject_prefix => turn_header::SUBJECT_PREFIX,
            reply_expected => turn_header::REPLY_EXPECTED,
            outcome_expected => turn_header::OUTCOME_EXPECTED,
            ending_prefix => turn_header::ENDING_PREFIX,
            end => turn_header::END,
            relations => MessageRelation::ALL.map(MessageRelation::header_word),
        },
    );
    for (name, source) in TEMPLATES {
        env.add_template(name, source).unwrap_or_else(|error| panic!("built-in prompt template {name} parses: {error}"));
    }
    env
});

/// The built-in environment, for a render that layers templates of its own over it.
pub(crate) fn environment() -> Environment<'static> {
    BUILTIN.clone()
}

/// Built-in template `name` rendered with `context`. The built-in templates and their contexts
/// are this crate's and its callers' own, so a failure to render is a bug, not an input error.
pub fn render(name: &str, context: impl Serialize) -> String {
    BUILTIN
        .get_template(name)
        .and_then(|template| template.render(context))
        .unwrap_or_else(|error| panic!("built-in prompt template {name} renders: {error:#}"))
}

/// A crew's address book (`flotilla_messaging::CrewAddressBook`, passed as a value so this crate
/// needs no messaging dependency) as the section its brief and `flotilla message contacts` show.
pub fn address_book(book: &impl Serialize) -> String {
    let mut text = render(ADDRESS_BOOK, book);
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn book(supervision: serde_json::Value, routing_issue: Option<&str>, titled: Option<serde_json::Value>) -> serde_json::Value {
        let mut book = json!({
            "own_address": "p/c/work/coder",
            "supervision": supervision,
            "contacts": [{ "address": "p/c/work/reviewer", "relation": "peer", "project": "p", "terminal": null }],
        });
        if let Some(issue) = routing_issue {
            book["routing_issue"] = json!(issue);
        }
        if let Some(titled) = titled {
            book["titled"] = titled;
        }
        book
    }

    // The address book names each supervisor, says when there is none or why routing failed, and
    // lists contacts by relation, ending with how to refresh it.
    #[test]
    fn address_book_names_supervision_and_contacts() {
        let supervised = address_book(&book(json!([{ "address": "p/governor", "relation": "supervisor", "project": "p" }]), None, None));
        assert_eq!(
            supervised,
            "## Address book\n\nOwn address: `p/c/work/coder`\n\nSupervision path:\n- `p/governor` (supervisor, project `p`)\n\
             - `p/c/work/reviewer` (Peer, project `p`)\n\nRefresh with `flotilla message contacts`.\n"
        );
        let unsupervised = address_book(&book(json!([]), None, None));
        assert!(unsupervised.contains("- No current subscriber; inspect the charter's subscriptions and holder declarations.\n"));
        let misrouted = address_book(&book(json!([]), Some("unknown Project `missing`"), None));
        assert!(misrouted.contains("- Routing configuration: unknown Project `missing`\n"), "{misrouted}");
        assert!(!misrouted.contains("No current subscriber"), "{misrouted}");
    }

    // A title resolves to every convoy at its nearest level, to one, or to none.
    #[test]
    fn address_book_reports_what_a_title_resolved_to() {
        let candidate =
            |name: &str| json!({ "address": format!("project:p/convoy:{name}"), "name": name, "title": "Review", "project": "p" });
        let two = address_book(&book(
            json!([]),
            None,
            Some(json!({ "title": "Review", "level": "started_by_you", "candidates": [candidate("a"), candidate("b")] })),
        ));
        assert!(
            two.contains(
                "\n## Title `Review`\n\n2 convoys started by you have this title; name one by its address:\n\
             - `project:p/convoy:a` (convoy `a`, project `p`)\n- `project:p/convoy:b` (convoy `b`, project `p`)\n\nRefresh"
            ),
            "{two}"
        );
        let one =
            address_book(&book(json!([]), None, Some(json!({ "title": "Review", "level": "fleet", "candidates": [candidate("a")] }))));
        assert!(one.contains("One convoy in the fleet has this title:\n- `project:p/convoy:a`"), "{one}");
        let none = address_book(&book(json!([]), None, Some(json!({ "title": "Review", "candidates": [] }))));
        assert!(none.contains("\n## Title `Review`\n\nNo convoy has this title.\n\nRefresh"), "{none}");
    }

    // The brief's header legend is generated from the words the turn framer writes headers in, so
    // a relation or fact the framer gains or renames reaches the legend.
    #[test]
    fn header_legend_speaks_the_framers_vocabulary() {
        let legend =
            BUILTIN.render_str(r#"{% import "builtin/partials.md" as say %}{{ say.header_legend() }}"#, ()).expect("legend renders");
        let (separator, until, end) = (turn_header::FACT_SEPARATOR, turn_header::ENDING_PREFIX, turn_header::END);
        let form = format!("`{}<sender> (<relation>){separator}<facts>{separator}{until}{end}]`", turn_header::OPEN);
        assert!(legend.contains(&form), "{legend}");
        for relation in MessageRelation::ALL {
            assert!(legend.contains(&format!("`{}`", relation.header_word())), "{relation:?} is missing from {legend}");
        }
        for word in [
            turn_header::SYSTEM_SENDER,
            turn_header::OPERATOR_SENDER,
            turn_header::REPLY_EXPECTED,
            turn_header::OUTCOME_EXPECTED,
            &format!("{}<name>", turn_header::NAMED_OPERATOR_PREFIX),
            &format!("{}<subject>", turn_header::SUBJECT_PREFIX),
            &format!("[{end}]"),
        ] {
            assert!(legend.contains(&format!("`{word}`")), "`{word}` is missing from {legend}");
        }
    }
}
