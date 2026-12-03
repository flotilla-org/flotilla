//! A subject's opens: the Facets its row, and the rows that are its Facets,
//! describe, grouped by the presentation each opens. The first presentation
//! with a route Wheelhouse can open is the subject's primary: its command
//! route is the primary's recipe and its `cleat-session` route the
//! primary's direct Cleat endpoint, between which the core chooses by the
//! Direct Cleat Attach setting. Other presentations publish nothing.

use binnacle_described::{group_by_presentation, Opening, RowFacet, Wire};
use wheelhouse_core::suggested_layout::CLEAT_PUBLICATION_LABEL;

use crate::subjects::{text, Facts};

const KEY_RECIPE: &str = "action.primary.recipe";
const KEY_PRIMARY_LABEL: &str = "action.primary.label";
const KEY_DIRECT_SCOPE: &str = "action.primary.direct.publication.scope";
const KEY_DIRECT_NAME: &str = "action.primary.direct.publication.name";
const KEY_DIRECT_LABEL: &str = "action.primary.direct.publication.label";
const KEY_DIRECT_SESSION: &str = "action.primary.direct.session";

/// A route Wheelhouse can open, as the primary's facts.
fn route(facet: &RowFacet<'_>) -> Option<Vec<(&'static str, String)>> {
    if !facet.reachable {
        return None;
    }
    match (facet.facet.recipe.as_str(), &facet.opening) {
        ("command", Opening::Command(argv)) if !argv.is_empty() => {
            Some(vec![(KEY_RECIPE, argv.iter().map(|word| shell_word(word)).collect::<Vec<_>>().join(" "))])
        }
        // Opened through the Tender publication of the Cleat daemon serving
        // it; a session in no vessel has only its host's paths, which open
        // nothing from another machine.
        ("cleat-session", Opening::Endpoint(fields)) => {
            let field = |name: &str| match fields.get(name) {
                Some(Wire::Text(value)) => Some(value.clone()),
                _ => None,
            };
            if field("label").as_deref() != Some(CLEAT_PUBLICATION_LABEL) {
                return None;
            }
            Some(vec![
                (KEY_DIRECT_SCOPE, field("scope")?),
                (KEY_DIRECT_NAME, field("name")?),
                (KEY_DIRECT_LABEL, CLEAT_PUBLICATION_LABEL.to_owned()),
                (KEY_DIRECT_SESSION, field("session")?),
            ])
        }
        _ => None,
    }
}

/// A subject's opens as its facts, from its `facets` in described order:
/// its own, then those of the rows that are its Facets. Of each kind of
/// route, the presentation's first is the one it opens through.
pub(crate) fn publish_opens<'a>(facets: impl IntoIterator<Item = RowFacet<'a>>, facts: &mut Facts) {
    let groups = group_by_presentation(facets);
    let opened = groups.iter().find(|group| group.routes.iter().any(|facet| route(facet).is_some()));
    for facet in opened.into_iter().flat_map(|group| &group.routes) {
        let Some(route) = route(facet) else { continue };
        if let Some(label) = &facet.facet.label {
            facts.entry(KEY_PRIMARY_LABEL.into()).or_insert_with(|| text(label));
        }
        for (key, value) in route {
            facts.entry(key.into()).or_insert_with(|| text(&value));
        }
    }
}

/// `word` as a shell reads it back as one word.
fn shell_word(word: &str) -> String {
    let plain = !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c));
    match plain {
        true => word.to_owned(),
        false => format!("'{}'", word.replace('\'', "'\\''")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_line_quotes_only_the_words_a_shell_would_split() {
        let line: Vec<String> = ["flotilla", "attach", "host:a/convoy:b%23c", "it's here"].iter().map(|w| shell_word(w)).collect();
        assert_eq!(line.join(" "), "flotilla attach host:a/convoy:b%23c 'it'\\''s here'");
    }
}
