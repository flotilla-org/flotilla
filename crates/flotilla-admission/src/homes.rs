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

/// The home of project `name` in `namespace`, as `here` reads it. `None` when no live copy is held
/// here, or a declared copy's root has not reached this home yet.
pub async fn project_home(
    projects: &dyn KindQueried<Project>,
    roots: &dyn ManifestRoots,
    namespace: &str,
    name: &str,
    here: &NodeId,
) -> Result<Option<NodeId>, String> {
    let sources = projects.query(namespace, &StoreQuery::names([name.to_owned()], true)).await.map_err(|error| error.to_string())?;
    definition_home(sources, roots, namespace, here).await
}

/// The home of the definition whose every held copy is `sources`, as `here` reads it.
pub async fn definition_home<T: Resource>(
    sources: Vec<ReadResourceObject<T>>,
    roots: &dyn ManifestRoots,
    namespace: &str,
    here: &NodeId,
) -> Result<Option<NodeId>, String> {
    let live = sources.into_iter().filter(|source| source.object.metadata.deletion_timestamp.is_none()).collect::<Vec<_>>();
    // A declaration owns the name: while any live copy carries a manifest stamp, its root decides.
    if let Some(declared) = live.iter().find(|source| source.object.metadata.annotations.contains_key(MANIFEST_RECONCILER_ROOT_ANNOTATION))
    {
        return declaring_root_home(&declared.object.metadata.annotations, roots, namespace).await;
    }
    let origin = |source: &ReadResourceObject<T>| match &source.provenance {
        ResourceProvenance::Local => here.clone(),
        ResourceProvenance::Replica { origin_root, .. } => origin_root.clone(),
    };
    // Replication keeps each origin's creation time, so every home orders the copies alike.
    Ok(live.iter().min_by_key(|source| (source.object.metadata.creation_timestamp, origin(source))).map(origin))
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
