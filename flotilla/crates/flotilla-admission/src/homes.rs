//! The one home that decides a project's rules.
//!
//! Definition reads merge every host's copy, so holding a copy never makes a home a definition's
//! home. A declared copy belongs to its ManifestRoot's home; an undeclared definition belongs to
//! its earliest creation, before later reapplications elsewhere. Every home resolves the same
//! copies to the same home, so a project's admissions meet at one writer.

use flotilla_protocol::NodeId;
use flotilla_resources::definition_provenance::{MANIFEST_RECONCILER_ROOT_ANNOTATION, MANIFEST_SOURCE_ANNOTATION};
use flotilla_resources::manifest_roots::ManifestRoots;
use flotilla_resources::{Project, ReadResourceObject, Resource, ResourceProvenance};
use flotilla_store::{kind_ports::KindQueried, StoreQuery};

/// Where a definition's home stands, as one home reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DefinitionHome {
    /// No live copy is held here.
    Unheld,
    /// A live copy is declared, but which home its declaration names is not known here yet.
    Undecided(String),
    At(NodeId),
}

/// The home of project `name` in `namespace`, as `here` reads it.
pub async fn project_home(
    projects: &dyn KindQueried<Project>,
    roots: &dyn ManifestRoots,
    namespace: &str,
    name: &str,
    here: &NodeId,
) -> Result<DefinitionHome, String> {
    let sources = projects.query(namespace, &StoreQuery::names([name.to_owned()], true)).await.map_err(|error| error.to_string())?;
    definition_home(sources, roots, namespace, here).await
}

/// The home of the definition whose every held copy is `sources`, as `here` reads it.
pub async fn definition_home<T: Resource>(
    sources: Vec<ReadResourceObject<T>>,
    roots: &dyn ManifestRoots,
    namespace: &str,
    here: &NodeId,
) -> Result<DefinitionHome, String> {
    let live = sources.into_iter().filter(|source| source.object.metadata.deletion_timestamp.is_none()).collect::<Vec<_>>();
    // A declaration owns the name: while any live copy carries a manifest stamp, its root decides.
    if let Some(declared) = live.iter().find(|source| source.object.metadata.annotations.contains_key(MANIFEST_RECONCILER_ROOT_ANNOTATION))
    {
        let annotations = &declared.object.metadata.annotations;
        return Ok(match declaring_root_home(annotations, roots, namespace).await? {
            Some(home) => DefinitionHome::At(home),
            None => DefinitionHome::Undecided(format!(
                "its declaring ManifestRoot `{}` is not known at this host yet",
                annotations.get(MANIFEST_RECONCILER_ROOT_ANNOTATION).map_or("", String::as_str)
            )),
        });
    }
    let origin = |source: &ReadResourceObject<T>| match &source.provenance {
        ResourceProvenance::Local => here.clone(),
        ResourceProvenance::Replica { origin_root, .. } => origin_root.clone(),
    };
    // Replication keeps each origin's creation time, so every home orders the copies alike.
    Ok(live
        .iter()
        .min_by_key(|source| (source.object.metadata.creation_timestamp, origin(source)))
        .map_or(DefinitionHome::Unheld, |source| DefinitionHome::At(origin(source))))
}

async fn declaring_root_home(
    annotations: &std::collections::BTreeMap<String, String>,
    roots: &dyn ManifestRoots,
    namespace: &str,
) -> Result<Option<NodeId>, String> {
    let Some(root) = annotations.get(MANIFEST_RECONCILER_ROOT_ANNOTATION) else { return Ok(None) };
    if let Some(root) = roots.root(namespace, root).await? {
        return Ok(Some(NodeId::new(root.home)));
    }
    // Shim `manifest-provenance-legacy-root`: older provenance named the host, not the
    // ManifestRoot. Match its source too, as manifest resolution does.
    let Some(source) = annotations.get(MANIFEST_SOURCE_ANNOTATION) else { return Ok(None) };
    let mut matching =
        roots.roots(namespace).await?.into_iter().filter(|candidate| candidate.spec.host == *root && candidate.spec.source == *source);
    let first = matching.next();
    Ok(if matching.next().is_none() { first.map(|root| NodeId::new(root.home)) } else { None })
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};
    use flotilla_resources::manifest_roots::{PassReport, RootDeclaration, RootView};
    use flotilla_resources::{DocumentKey, ObjectMeta, ProjectSpec, ResolutionAction, ResourceObject};

    use super::*;

    /// A host that holds no ManifestRoot.
    struct NoRoots;

    #[async_trait::async_trait]
    impl ManifestRoots for NoRoots {
        async fn root(&self, _: &str, _: &str) -> Result<Option<RootView>, String> {
            Ok(None)
        }
        async fn roots(&self, _: &str) -> Result<Vec<RootView>, String> {
            Ok(Vec::new())
        }
        async fn declare(&self, _: &str, _: &str, _: RootDeclaration) -> Result<RootView, String> {
            unreachable!("a home is read, not declared")
        }
        async fn retire(&self, _: &str, _: &str) -> Result<(), String> {
            unreachable!("a home is read, not retired")
        }
        async fn record_pass(&self, _: &str, _: &str, _: PassReport) -> Result<(), String> {
            unreachable!("a home is read, not passed")
        }
        async fn record_source(&self, _: &str, _: &str, _: Option<String>, _: Option<&str>) -> Result<(), String> {
            unreachable!("a home is read, not sourced")
        }
        async fn claim_resolution(&self, _: &str, _: &str, _: &DocumentKey, _: &str) -> Result<bool, String> {
            unreachable!("a home is read, not claimed")
        }
        async fn request_resolution(&self, _: &str, _: &str, _: &DocumentKey, _: ResolutionAction, _: &str) -> Result<String, String> {
            unreachable!("a home is read, not resolved")
        }
        async fn set_suspended(&self, _: &str, _: &str, _: &DocumentKey, _: bool) -> Result<(), String> {
            unreachable!("a home is read, not suspended")
        }
    }

    fn copy(origin: &str, second: u32, root: Option<&str>) -> ReadResourceObject<Project> {
        let mut annotations = std::collections::BTreeMap::new();
        if let Some(root) = root {
            annotations.insert(MANIFEST_RECONCILER_ROOT_ANNOTATION.to_owned(), root.to_owned());
        }
        let metadata = ObjectMeta {
            name: "fleet".into(),
            namespace: "flotilla".into(),
            resource_version: "1".into(),
            labels: Default::default(),
            annotations,
            owner_references: Vec::new(),
            finalizers: Vec::new(),
            deletion_timestamp: None,
            creation_timestamp: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, second).single().expect("instant"),
            merge: None,
        };
        let object = ResourceObject { metadata, spec: ProjectSpec::builder().display_name("Fleet".into()).build(), status: None };
        let provenance =
            ResourceProvenance::Replica { origin_root: NodeId::new(origin), last_synced_at: object.metadata.creation_timestamp };
        ReadResourceObject { object, provenance }
    }

    #[tokio::test]
    async fn a_declared_copy_whose_root_is_not_held_here_leaves_the_home_undecided() {
        let sources = vec![copy("earliest", 0, None), copy("declarer", 1, Some("manifest-root"))];
        let home = definition_home(sources, &NoRoots, "flotilla", &NodeId::new("here")).await.expect("read");
        assert!(matches!(home, DefinitionHome::Undecided(_)), "no home is named in the root's place: {home:?}");
    }
}
