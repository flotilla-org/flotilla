//! Why a definition was written, as its change says it (#4024).
//!
//! A definition row holds only its own fields. Its writer's stamps become its change: the writer,
//! by what declared the definition, and the change's items, the records it was made from, each at
//! a revision when it has one. [`change_of`] maps an origin to that change; [`origin_of`] rebuilds
//! the origin from a record's last change, with what the change does not hold read from the
//! records it names: a manifest's source from its root, a document's path from the root's
//! baselines, and a template's project from its own `project` column.
//!
//! | Origin | Writer | Items |
//! |---|---|---|
//! | manifest document | `manifest-reconciler` | the ManifestRoot at the revision applied |
//! | charter document | `manifest-reconciler` | the above; the Project delegated to; the charter Repository at its commit when the charter is a repository's |
//! | project operations entry | `project-operations` | the Repository at the commit; the Project |
//! | project image layer | `project-image` | the Project at the commit |
//! | project declaration | `project-declaration` | the Repository at the commit; the declaration's directory is the Project's own column |
//! | whole-repository Project | `whole-repository-project` | none |
//! | admission snapshot | `admission` | none |
//! | operator apply | `operator` | none |

use std::{collections::BTreeMap, sync::Arc};

use flotilla_engine_store::views::ViewRead;

use flotilla_protocol::RepositoryKey;
use flotilla_resources::{
    definitions::{CharterOrigin, DefinitionOrigin},
    DocumentKey, RepositorySpec,
};
use flotilla_schema::{read::EngineRead, ChangeHeader, ChangeItem, Identity, Kind, KindCode, NewChange, ReadError, Timestamp};
use flotilla_state_machines::Resource;

use super::manifest_root::{base, generation_name};
use super::reads::StoreReads;
use crate::stored::{
    manifest_root::{ManifestRoot, RootLabel, RootSpec},
    project::ProjectDefinition,
    repository::RepositoryRecord,
};

pub(crate) const MANIFEST: &str = "manifest-reconciler";
pub(crate) const PROJECT_OPERATIONS: &str = "project-operations";
pub(crate) const PROJECT_IMAGE: &str = "project-image";
pub(crate) const PROJECT_DECLARATION: &str = "project-declaration";
pub(crate) const WHOLE_REPOSITORY: &str = "whole-repository-project";
pub(crate) const ADMISSION: &str = "admission";
pub(crate) const OPERATOR: &str = "operator";

/// The namespace the decided store's records are served in; a charter's scope names it.
const NAMESPACE: &str = "flotilla";

const ROOT: KindCode = <Resource<ManifestRoot> as Kind>::CODE;
const REPOSITORY: KindCode = <RepositoryRecord as Kind>::CODE;
const PROJECT: KindCode = <ProjectDefinition as Kind>::CODE;
const CONVOY: KindCode = <Resource<flotilla_state_machines::machines::convoy::Convoy> as Kind>::CODE;

fn item(kind: KindCode, name: &str, home: &str, revision: Option<&str>) -> ChangeItem {
    ChangeItem { record: Identity { kind, name: name.to_owned(), home: home.to_owned() }, revision: revision.map(str::to_owned) }
}

/// The prefix of an inline charter's source, as charter delegation writes it.
const INLINE_CHARTER: &str = "inline charter ";

/// The repository a charter source names, by its key: `{repo}@{branch}:{path}`, as charter
/// delegation writes a repository pointer's. A branch holds no `:` (git refuses one), so the path
/// follows the last `:`. Only a remote URL names a key here (an ssh remote's needs its host
/// resolved, which a store read cannot do), and a remote URL's path holds no `@`, so the repository
/// ends at the first `@` after its authority: a branch may hold `@`, a repository path may not. An
/// inline charter's source names no repository; another source that names none is warned of, since
/// its change then holds the root's revision alone.
fn charter_repository(source: &str) -> Option<RepositoryKey> {
    if source.starts_with(INLINE_CHARTER) {
        return None;
    }
    let repository = source
        .rsplit_once(':')
        .and_then(|(pointer, _)| {
            // The path starts at the first `/` after the scheme's `://`; the authority before it
            // may hold a user's `@`.
            let authority = pointer.find("://").map_or(0, |scheme| scheme + 3);
            let path = authority + pointer[authority..].find('/')?;
            let separator = path + pointer[path..].find('@')?;
            Some(&pointer[..separator])
        })
        .and_then(|repo| RepositorySpec::remote(repo).ok())
        .map(|spec| spec.key());
    if repository.is_none() {
        tracing::warn!(%source, "a charter source names no repository; its change holds the root's revision alone");
    }
    repository
}

/// The project a `namespace/project` scope names.
fn scoped_project(scope: &str) -> &str {
    scope.split_once('/').map_or(scope, |(_, project)| project)
}

/// The change a writer of `origin` at `home` makes, at `at`. The records its items name are this
/// home's: a definition is homed at the root that declares it, and each home holds its own record
/// of each repository it observes.
pub(crate) fn change_of(origin: &DefinitionOrigin, home: &str, at: Timestamp) -> NewChange {
    let (writer, items) = match origin {
        DefinitionOrigin::Operator => (OPERATOR, Vec::new()),
        DefinitionOrigin::Manifest { root, revision, charter, .. } => {
            let mut items = vec![item(ROOT, root, home, Some(revision))];
            if let Some(charter) = charter {
                items.push(item(PROJECT, scoped_project(&charter.scope), home, None));
                if let Some(repository) = charter.source.as_deref().and_then(charter_repository) {
                    items.push(item(REPOSITORY, &repository.0, home, Some(&charter.revision)));
                }
            }
            (MANIFEST, items)
        }
        DefinitionOrigin::ProjectOps { project, repository, commit, .. } => {
            (PROJECT_OPERATIONS, vec![item(REPOSITORY, repository, home, Some(commit)), item(PROJECT, project, home, None)])
        }
        DefinitionOrigin::ProjectImage { project, commit } => (PROJECT_IMAGE, vec![item(PROJECT, project, home, Some(commit))]),
        DefinitionOrigin::ProjectDeclaration { repository, commit, .. } => {
            (PROJECT_DECLARATION, vec![item(REPOSITORY, repository, home, Some(commit))])
        }
        DefinitionOrigin::WholeRepository => (WHOLE_REPOSITORY, Vec::new()),
        DefinitionOrigin::Snapshot { convoy } => (ADMISSION, convoy.iter().map(|convoy| item(CONVOY, convoy, home, None)).collect()),
    };
    NewChange::new(writer, at).with_items(items)
}

/// A live root a previous-generation stamp may name by its host: its name, host and source.
pub(crate) struct DeclaringRoot {
    pub name: String,
    pub host: String,
    pub source: String,
}

/// The root a manifest `origin` names, when it names one.
pub(crate) fn stamped_root(origin: &DefinitionOrigin) -> Option<&str> {
    match origin {
        DefinitionOrigin::Manifest { root, .. } => Some(root),
        _ => None,
    }
}

/// Shim `manifest-provenance-legacy-root`: older provenance named the declaring host, not its ManifestRoot.
/// For a manifest `origin` whose root names no root at any home, the stamp is read as such a host:
/// the root becomes the one among `here`, the live roots of the record's home, with that host and
/// the origin's source, as the convoy-ensure reconciler's fallback matches it. No such root, or
/// several, is refused with which. Retires, with that fallback, when no stored definition's stamp
/// names a host.
pub(crate) fn legacy_root(mut origin: DefinitionOrigin, here: &[DeclaringRoot]) -> Result<DefinitionOrigin, String> {
    let DefinitionOrigin::Manifest { root, source, .. } = &mut origin else { return Ok(origin) };
    let source = source.as_deref().unwrap_or_default();
    let matching: Vec<&str> =
        here.iter().filter(|held| held.host == *root && held.source == source).map(|held| held.name.as_str()).collect();
    match matching.as_slice() {
        [name] => {
            *root = (*name).to_owned();
            Ok(origin)
        }
        [] => Err(format!(
            "its manifest stamp names `{root}`, no root: as a previous-generation host stamp, no live root at its home declares host `{root}` with source `{source}`"
        )),
        several => Err(format!(
            "its manifest stamp names `{root}`, no root: as a previous-generation host stamp, {} live roots at its home declare host `{root}` with source `{source}`: {}",
            several.len(),
            several.join(", ")
        )),
    }
}

/// Why a record stamped with `root` is refused at a home that does not hold that root, which
/// `homes` hold: manifest stamps belong to the manifest reconciler at the root's home.
pub(crate) fn declared_elsewhere(root: &str, homes: &[&str]) -> String {
    format!(
        "its manifest stamp names root `{root}`, which this home does not hold: the record is declared at the root's home ({})",
        homes.join(", ")
    )
}

/// The manifest root `origin` names, against the views `reads` reads, for a record written at
/// `home`. A root this home holds leaves `origin` as it is; a root only other homes hold is
/// refused, since the record is declared there; a name no home holds as a root is read as a
/// previous-generation host stamp ([`legacy_root`]) against this home's bound roots.
pub(crate) fn resolve_stamped_root(reads: &StoreReads, home: &str, origin: DefinitionOrigin) -> Result<DefinitionOrigin, String> {
    let Some(root) = stamped_root(&origin) else { return Ok(origin) };
    let read = reads.viewed()?;
    let held = read.named::<Resource<ManifestRoot>>(root).and_then(|held| held.resolving(home)).map_err(|error| error.to_string())?;
    if held.iter().any(|held| *held.home == *home) {
        return Ok(origin);
    }
    if !held.is_empty() {
        return Err(declared_elsewhere(root, &held.iter().map(|held| &*held.home).collect::<Vec<_>>()));
    }
    let here = declaring_roots(&read.in_place(), home).map_err(|error| error.to_string())?;
    legacy_root(origin, &here)
}

/// The bound roots at `home`.
pub(super) fn declaring_roots(read: &impl EngineRead, home: &str) -> Result<Vec<DeclaringRoot>, ReadError> {
    let mut roots = Vec::new();
    for root in read.every_at::<RootSpec>(home)? {
        let root = root?;
        if root.get(RootSpec::STATE)? == RootLabel::Bound {
            let (host, source) = (root.get(RootSpec::HOST)?.to_owned(), root.get(RootSpec::SOURCE)?.to_owned());
            roots.push(DeclaringRoot { name: base(root.name()).to_owned(), host, source });
        }
    }
    Ok(roots)
}

/// The project a workflow template written with `origin` is materialised for: its `project` column.
pub(crate) fn materialized_project(origin: &DefinitionOrigin) -> Option<String> {
    match origin {
        DefinitionOrigin::Manifest { materialized_project, .. } => materialized_project.clone(),
        DefinitionOrigin::ProjectOps { project, .. } => Some(project.clone()),
        _ => None,
    }
}

/// The roots a pass over records has read: each one's source and its documents' paths by kind and
/// name, so a rescan reads each root once, not once per record it declares.
#[derive(Default)]
pub(crate) struct Roots(BTreeMap<Identity, Option<Root>>);

/// A root's source, and the path of each document it declares, by kind and name.
struct Root {
    source: String,
    paths: BTreeMap<(String, String), String>,
}

impl Roots {
    fn get(&mut self, read: &ViewRead, root: &Identity) -> Option<&Root> {
        self.0.entry(root.clone()).or_insert_with(|| load_root(read, root)).as_ref()
    }
}

/// The origin of record `name` of resource kind `kind`, rebuilt from its last change, with `project`
/// its own `project` column (a workflow template's). A record no change explains is an operator's.
pub(crate) fn origin_of(
    read: &ViewRead,
    roots: &mut Roots,
    kind: &str,
    name: &str,
    change: Option<&ChangeHeader>,
    project: Option<&str>,
) -> DefinitionOrigin {
    let Some(change) = change else { return DefinitionOrigin::Operator };
    let named = |code: KindCode| change.items.iter().find(|item| item.record.kind == code);
    let revision = |item: &ChangeItem| item.revision.clone().unwrap_or_default();
    match change.writer.as_str() {
        MANIFEST => {
            let Some(root) = named(ROOT) else { return DefinitionOrigin::Operator };
            let (source, path) = match roots.get(read, &root.record) {
                Some(held) => (Some(held.source.clone()), held.paths.get(&(kind.to_owned(), name.to_owned())).cloned()),
                None => (None, None),
            };
            let charter = named(PROJECT).map(|project| CharterOrigin {
                source: None,
                revision: named(REPOSITORY).map_or_else(|| revision(root), revision),
                scope: format!("{NAMESPACE}/{}", project.record.name),
            });
            DefinitionOrigin::Manifest {
                root: root.record.name.clone(),
                source,
                path,
                revision: revision(root),
                charter,
                materialized_project: project.map(str::to_owned),
            }
        }
        PROJECT_OPERATIONS => match (named(PROJECT), named(REPOSITORY)) {
            (Some(project), Some(repository)) => DefinitionOrigin::ProjectOps {
                project: project.record.name.clone(),
                repository: repository.record.name.clone(),
                commit: revision(repository),
                entry_path: None,
            },
            _ => DefinitionOrigin::Operator,
        },
        PROJECT_IMAGE => match named(PROJECT) {
            Some(project) => DefinitionOrigin::ProjectImage { project: project.record.name.clone(), commit: revision(project) },
            None => DefinitionOrigin::Operator,
        },
        PROJECT_DECLARATION => match named(REPOSITORY) {
            Some(repository) => {
                // The declaration's directory is the Project's own column, which its reader adds.
                DefinitionOrigin::ProjectDeclaration {
                    repository: repository.record.name.clone(),
                    commit: revision(repository),
                    directory: None,
                }
            }
            None => DefinitionOrigin::Operator,
        },
        WHOLE_REPOSITORY => DefinitionOrigin::WholeRepository,
        ADMISSION => DefinitionOrigin::Snapshot { convoy: named(CONVOY).map(|convoy| convoy.record.name.clone()) },
        _ => DefinitionOrigin::Operator,
    }
}

/// The source of `root`, and the path of each document it declares: the root's baselines list
/// every one. None while the views hold no such root.
fn load_root(read: &ViewRead, root: &Identity) -> Option<Root> {
    let held = live_generation(read, root)?;
    let spec = held.spec();
    let paths = spec
        .baselines
        .keys()
        .filter_map(|document| serde_json::from_value::<DocumentKey>(serde_json::Value::String(document.0.to_string())).ok())
        .map(|key| ((key.kind, key.name), key.path))
        .collect();
    Some(Root { source: spec.source.to_string(), paths })
}

/// The generation of `root` that reads for it at its home: a change names a root by the name it
/// was declared under, and a root declared again after it retired is that name's next generation.
/// The newest bound generation, else the newest. Generations are numbered from the declared name
/// up and none is deleted, so each is a keyed read of its state, and only the one chosen is read
/// whole. None while the state of one of them does not read: which generation reads for the root is
/// not known.
fn live_generation(read: &ViewRead, root: &Identity) -> Option<Arc<Resource<ManifestRoot>>> {
    read.get(&reading_generation(&read.in_place(), root)?, &root.home).ok()?
}

/// The name of the generation [`live_generation`] reads.
pub(super) fn reading_generation(read: &impl EngineRead, root: &Identity) -> Option<String> {
    let (mut newest, mut bound) = (None, None);
    for generation in 0.. {
        let name = generation_name(&root.name, generation);
        let Some(held) = read.get::<RootSpec>(&name, &root.home).ok()? else { break };
        if held.get(RootSpec::STATE).ok()? == RootLabel::Bound {
            bound = Some(name.clone());
        }
        newest = Some(name);
    }
    bound.or(newest)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour (#4024): a charter's repository is named by its key when the charter is a
    // repository's, and an inline charter names none.
    #[test]
    fn a_charter_names_its_repository_by_key() {
        let key = |repo: &str| RepositorySpec::remote(repo).expect("spec").key();
        for (source, repo) in [
            ("https://example.test/app-ops@reviewed:charter", "https://example.test/app-ops"),
            ("https://example.test/app-ops@main:", "https://example.test/app-ops"),
            ("https://example.test/app-ops@release/2026@q4:charter", "https://example.test/app-ops"),
            ("https://bot@example.test/app-ops@main:charter", "https://bot@example.test/app-ops"),
        ] {
            assert_eq!(charter_repository(source), Some(key(repo)), "{source}");
        }
        assert_eq!(charter_repository("inline charter flotilla/p in ops.yaml"), None);
        assert_eq!(charter_repository("not a pointer"), None);
        // An ssh remote's key needs its host resolved, which a store read cannot do: no item.
        assert_eq!(charter_repository("git@github.com:acme/app-ops.git@main:charter/ops"), None);
        assert_eq!(scoped_project("flotilla/p"), "p");
    }
}
