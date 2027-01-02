//! A subject's opens: the Facets its row, and the rows that are its Facets,
//! describe, grouped by the presentation each opens. Each presentation with
//! a route Wheelhouse knows is a Facet of the subject's own, a layout slot
//! keyed by the presentation: ready on its first reachable route, an
//! endpoint before a command, else unavailable with the Facet's reason.
//! The first presentation with a command or Cleat route is also the
//! primary: its command route is the primary's recipe and its
//! `cleat-session` route the primary's direct Cleat endpoint, between which
//! the core chooses by the Direct Cleat Attach setting.
//!
//! A crew's session that has ended has its saved conversation besides, which
//! its flotillad keeps: nothing it described for its run opens any more.
//!
//! A subject's members (a convoy's seats, each its current session) follow as slots of their own,
//! each showing its member's primary, which the core resolves from the
//! member as opening it directly would.

use binnacle_described::{group_by_presentation, Opening, PresentationRoutes, RowFacet, Wire};
use wheelhouse_core::suggested_layout::{
    default_primary_role, is_slot_key, posix_word, AGENT_VIEW_PUBLICATION_LABEL, CLEAT_PUBLICATION_LABEL, CONVERSATION_FACET,
    KEY_PRIMARY_OPENS, PRIMARY_SLOT,
};
use wheelhouse_core::MetadataValue;

use crate::subjects::{seat, text, Facts, Subject};

const KEY_RECIPE: &str = "action.primary.recipe";
const KEY_PRIMARY_LABEL: &str = "action.primary.label";
const KEY_DIRECT_SCOPE: &str = "action.primary.direct.publication.scope";
const KEY_DIRECT_NAME: &str = "action.primary.direct.publication.name";
const KEY_DIRECT_LABEL: &str = "action.primary.direct.publication.label";
const KEY_DIRECT_SESSION: &str = "action.primary.direct.session";
const KEY_LAYOUT_VERSION: &str = "layout.version";
const KEY_LAYOUT_SLOTS: &str = "layout.slots";

/// What a Facet's row gives its recipe, by field, when it is text.
fn field(facet: &RowFacet<'_>, name: &str) -> Option<String> {
    match &facet.opening {
        Opening::Endpoint(fields) => match fields.get(name) {
            Some(Wire::Text(value)) => Some(value.clone()),
            _ => None,
        },
        Opening::Command(_) => None,
    }
}

/// A home's command, run here: its `flotilla` against `daemon`, since the
/// home can't know how it is reached from this machine. Any other program's
/// is as the home wrote it.
fn at_daemon<'a>(argv: &'a [String], daemon: &'a [String]) -> impl Iterator<Item = &'a str> {
    let (program, args) = argv.split_at(argv.len().min(1));
    let daemon = if program == ["flotilla"] { daemon } else { &[] };
    program.iter().chain(daemon).chain(args).map(String::as_str)
}

/// A route Wheelhouse can open, as the primary's facts.
fn route(facet: &RowFacet<'_>, daemon: &[String]) -> Option<Vec<(&'static str, String)>> {
    if !facet.reachable {
        return None;
    }
    match (facet.facet.recipe.as_str(), &facet.opening) {
        ("command", Opening::Command(argv)) if !argv.is_empty() => {
            Some(vec![(KEY_RECIPE, at_daemon(argv, daemon).map(posix_word).collect::<Vec<_>>().join(" "))])
        }
        // Opened through the Tender publication of the Cleat daemon serving
        // it; a session in no vessel has only its host's paths, which open
        // nothing from another machine.
        ("cleat-session", Opening::Endpoint(_)) => {
            if field(facet, "label").as_deref() != Some(CLEAT_PUBLICATION_LABEL) {
                return None;
            }
            Some(vec![
                (KEY_DIRECT_SCOPE, field(facet, "scope")?),
                (KEY_DIRECT_NAME, field(facet, "name")?),
                (KEY_DIRECT_LABEL, CLEAT_PUBLICATION_LABEL.to_owned()),
                (KEY_DIRECT_SESSION, field(facet, "session")?),
            ])
        }
        _ => None,
    }
}

/// A route Wheelhouse can open, as a layout slot's recipe fields.
fn slot_route(facet: &RowFacet<'_>, daemon: &[String]) -> Option<Vec<(String, String)>> {
    if !facet.reachable {
        return None;
    }
    let fields = |kind: &str, names: &[&str]| -> Option<Vec<(String, String)>> {
        let mut fields = vec![("kind".to_owned(), kind.to_owned())];
        for name in names {
            fields.push((name.to_string(), field(facet, name)?));
        }
        Some(fields)
    };
    match (facet.facet.recipe.as_str(), &facet.opening) {
        ("command", Opening::Command(argv)) if !argv.is_empty() => {
            let argv = at_daemon(argv, daemon).enumerate().map(|(n, word)| (format!("argv.{n}"), word.to_owned()));
            Some(std::iter::once(("kind".to_owned(), "command".to_owned())).chain(argv).collect())
        }
        ("cleat-session", Opening::Endpoint(_)) if field(facet, "label").as_deref() == Some(CLEAT_PUBLICATION_LABEL) => {
            fields("cleat-binding", &["scope", "name", "session"])
        }
        ("agent-session", Opening::Endpoint(_)) if field(facet, "label").as_deref() == Some(AGENT_VIEW_PUBLICATION_LABEL) => {
            fields("agent-session", &["scope", "name", "label", "thread"])
        }
        _ => None,
    }
}

/// The recipe fields of the saved conversation of the session at `address`,
/// read where `daemon` is: its publication, or this machine's own.
fn saved_route(address: &str, daemon: &[String]) -> Vec<(String, String)> {
    let mut fields = vec![("kind".to_owned(), "saved-conversation".to_owned()), ("session".to_owned(), address.to_owned())];
    if let [option, publication] = daemon {
        if option == "--daemon" {
            fields.push(("daemon".to_owned(), publication.clone()));
        }
    }
    fields
}

/// Whether Wheelhouse knows `facet`'s recipe, reached or not.
fn known(facet: &RowFacet<'_>) -> bool {
    matches!(facet.facet.recipe.as_str(), "command" | "cleat-session" | "agent-session")
}

/// A subject's opens as its facts, from its `facets` in described order:
/// its own, then those of the rows that are its Facets; then a slot for
/// each of its `members`. `daemon` is where `flotilla` finds them, and `saved`
/// whether it is a crew's session that has ended.
pub(crate) fn publish_opens<'a>(
    subject: &Subject,
    facets: impl IntoIterator<Item = RowFacet<'a>>,
    members: &[Subject],
    daemon: &[String],
    saved: bool,
    facts: &mut Facts,
) {
    let groups = group_by_presentation(facets);
    publish_primary(&groups, daemon, facts);
    let mut keys: Vec<String> = Vec::new();
    for group in &groups {
        let Some(key) = group.presentation.filter(|key| is_slot_key(key) && !keys.iter().any(|k| k == key)) else { continue };
        if !group.routes.iter().any(known) || (saved && key == CONVERSATION_FACET) {
            continue;
        }
        let at = |field: &str| format!("layout.slot.{key}.{field}");
        facts.insert(at("entity"), MetadataValue::EntityRefs(vec![subject.entity()]));
        facts.insert(at("facet"), text(key));
        let endpoint =
            group.routes.iter().filter(|facet| !matches!(facet.opening, Opening::Command(_))).find_map(|facet| slot_route(facet, daemon));
        match endpoint.or_else(|| group.routes.iter().find_map(|facet| slot_route(facet, daemon))) {
            Some(route) => {
                facts.insert(at("state"), text("ready"));
                facts.insert(at("target"), text(&subject.address));
                for (field, value) in route {
                    facts.insert(at(&field), text(&value));
                }
            }
            None => {
                facts.insert(at("state"), text("unavailable"));
                if let Some(reason) = group.routes.iter().find_map(|facet| facet.reason) {
                    facts.insert(at("reason"), text(reason));
                }
            }
        }
        keys.push(key.to_owned());
    }
    if saved {
        let at = |field: &str| format!("layout.slot.{CONVERSATION_FACET}.{field}");
        facts.insert(at("entity"), MetadataValue::EntityRefs(vec![subject.entity()]));
        facts.insert(at("facet"), text(CONVERSATION_FACET));
        facts.insert(at("state"), text("ready"));
        facts.insert(at("target"), text(&subject.address));
        facts.extend(saved_route(&subject.address, daemon).into_iter().map(|(field, value)| (at(&field), text(&value))));
        keys.push(CONVERSATION_FACET.to_owned());
    }
    for member in members {
        let key = member_key(member);
        if keys.contains(&key) {
            continue;
        }
        let at = |field: &str| format!("layout.slot.{key}.{field}");
        facts.insert(at("entity"), MetadataValue::EntityRefs(vec![member.entity()]));
        facts.insert(at("facet"), text(PRIMARY_SLOT));
        if let Some(role) = default_primary_role(&member.kind) {
            facts.insert(at("role"), text(role));
        }
        keys.push(key);
    }
    if !keys.is_empty() {
        facts.insert(KEY_LAYOUT_VERSION.into(), text(&keys.join(",")));
        facts.insert(KEY_LAYOUT_SLOTS.into(), MetadataValue::StringList(keys));
    }
}

/// A member's slot key, from its seat's address: its letters and digits,
/// the rest dashes, and a long one cut short with a hash of the whole. A
/// relaunch fills the same seat, so its slot stays and shows the new launch.
fn member_key(member: &Subject) -> String {
    let seat = seat(&member.address);
    let slug: String = seat.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    let slug = slug.trim_start_matches('-');
    if slug.len() <= 64 && !slug.is_empty() {
        return slug.to_owned();
    }
    let hash = seat.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    format!("{}-{hash:016x}", &slug[..slug.len().min(47)])
}

/// The primary: the first presentation with a command or Cleat route. Of
/// each kind of route, the presentation's first is the one it opens through.
fn publish_primary(groups: &[PresentationRoutes<'_>], daemon: &[String], facts: &mut Facts) {
    let Some(opened) = groups.iter().find(|group| group.routes.iter().any(|facet| route(facet, daemon).is_some())) else { return };
    if let Some(key) = opened.presentation {
        facts.insert(KEY_PRIMARY_OPENS.into(), text(key));
    }
    for facet in &opened.routes {
        let Some(route) = route(facet, daemon) else { continue };
        if let Some(label) = &facet.facet.label {
            facts.entry(KEY_PRIMARY_LABEL.into()).or_insert_with(|| text(label));
        }
        for (key, value) in route {
            facts.entry(key.into()).or_insert_with(|| text(&value));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_line_quotes_only_the_words_a_shell_would_split() {
        let line: Vec<String> = ["flotilla", "attach", "host:a/convoy:b%23c", "it's here"].iter().map(|w| posix_word(w)).collect();
        assert_eq!(line.join(" "), "flotilla attach host:a/convoy:b%23c 'it'\\''s here'");
    }
}
