//! The Forges an address can resolve through, selected by what names them.

use std::collections::{BTreeMap, BTreeSet};

use crate::{kind_ports::KindQueried, selected_definitions, Forge, ForgeSpec, ResourceError, ResourceObject, StoreQuery};

/// The declared Forges whose forge id, or one of whose hosts, appears as a word in `texts`. An
/// address resolves through a Forge only by its id or a host it names, so no Forge left out
/// resolves any address the texts spell.
pub async fn forges_named<'a>(
    forges: &dyn KindQueried<Forge>,
    namespace: &str,
    texts: impl IntoIterator<Item = &'a str>,
) -> Result<Vec<ForgeSpec>, ResourceError> {
    Ok(forge_definitions_named(forges, namespace, texts).await?.into_iter().map(|forge| forge.spec).collect())
}

/// [`forges_named`]'s Forges, as their definitions read.
pub async fn forge_definitions_named<'a>(
    forges: &dyn KindQueried<Forge>,
    namespace: &str,
    texts: impl IntoIterator<Item = &'a str>,
) -> Result<Vec<ResourceObject<Forge>>, ResourceError> {
    let mut words = BTreeSet::new();
    for text in texts {
        // A host may carry its port (`host:8443`), and an SCP-style remote joins its host to its
        // path with a colon (`git@host:owner/repo`): both splits are taken.
        for word_char in [
            |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'),
            |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':'),
        ] {
            words.extend(text.split(|c: char| !word_char(c)).filter(|word| !word.is_empty()).map(str::to_ascii_lowercase));
        }
    }
    if words.is_empty() {
        return Ok(Vec::new());
    }
    let selection = StoreQuery {
        any_of: Some(vec![
            StoreQuery::names(words.iter().cloned(), true),
            StoreQuery {
                field_values: BTreeMap::from([("spec.remote_hosts.*".into(), words.into_iter().collect())]),
                ..Default::default()
            },
        ]),
        ..Default::default()
    };
    selected_definitions(forges, namespace, selection).await
}

/// The declared Forges `record` names anywhere, as [`forges_named`] selects them.
pub async fn forges_named_by<T: serde::Serialize>(
    forges: &dyn KindQueried<Forge>,
    namespace: &str,
    record: &T,
) -> Result<Vec<ForgeSpec>, ResourceError> {
    let text = serde_json::to_string(record).map_err(|error| ResourceError::other(format!("encode record: {error}")))?;
    forges_named(forges, namespace, [text.as_str()]).await
}
