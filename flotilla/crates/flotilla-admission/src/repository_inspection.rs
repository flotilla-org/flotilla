use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use async_trait::async_trait;
use flotilla_charter::ops_entry::OperationalEntryFile;
use flotilla_resources::{Project, ProjectRepositoryRole, ReadResourceObject, RepositoryKey, RepositorySpec, ResourceProvenance};

#[derive(Debug, Clone, PartialEq, Eq, bon::Builder)]
pub struct LocalCheckoutInspection {
    pub path: PathBuf,
    pub host_ref: String,
    pub git_ref: String,
    pub is_main: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryInspection {
    pub spec: RepositorySpec,
    pub checkout: LocalCheckoutInspection,
    pub transport_url: Option<String>,
    /// The checkout path was associated with a different Repository whose
    /// history could not be connected to this inspection.
    pub replaces_prior_repository: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectDeclarationInspection {
    pub repository: RepositoryInspection,
    pub yaml: String,
    pub commit: String,
    /// The directory of the repository whose `project.yaml` was read, relative to its root; none
    /// for the root's own (#4792).
    pub directory: Option<String>,
}

impl ProjectDeclarationInspection {
    /// The declaration's file, relative to its repository's root.
    pub fn file(&self) -> String {
        flotilla_charter::project_declaration::declaration_file(self.directory.as_deref())
    }
}

/// The directory `target` names inside the checkout at `checkout`, relative to its root, with `/`
/// separators: none for the root itself. Both are physical paths. A target outside the checkout is
/// refused.
pub fn declaration_directory_in(checkout: &Path, target: &Path) -> Result<Option<String>, String> {
    let relative = target
        .strip_prefix(checkout)
        .map_err(|_| format!("{} is not inside its repository's checkout {}", target.display(), checkout.display()))?;
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            std::path::Component::Normal(part) => {
                parts.push(part.to_str().ok_or_else(|| format!("{} is not a UTF-8 path", target.display()))?.to_owned())
            }
            std::path::Component::CurDir => {}
            _ => return Err(format!("{} is not a directory inside its repository's checkout", target.display())),
        }
    }
    Ok((!parts.is_empty()).then(|| parts.join("/")))
}

/// Whether the operational entry at `path`, relative to its repository's root, lies in
/// `directory`: every entry does for none, the root.
pub fn in_declaration_directory(directory: Option<&str>, path: &str) -> bool {
    directory.is_none_or(|directory| path.strip_prefix(directory).is_some_and(|rest| rest.starts_with('/')))
}

#[derive(Debug, Clone, PartialEq, Eq, bon::Builder)]
pub struct OperationalEntriesInspection {
    pub source_root: Option<String>,
    pub repository: RepositoryInspection,
    pub commit: String,
    pub files: Vec<OperationalEntryFile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepositoryContinuity {
    Continuous { evidence: String },
    Unproven { evidence: String },
}

impl RepositoryInspection {
    pub fn key(&self) -> RepositoryKey {
        self.spec.key()
    }
}

#[async_trait]
pub trait RepositoryInspector: Send + Sync {
    fn owns_charter(&self, _host: &str) -> bool {
        true
    }
    async fn charter_snapshot(
        &self,
        _source: &flotilla_resources::CharterSource,
    ) -> Result<flotilla_charter::charter_store::CharterSnapshot, String> {
        Err("bound charter inspection is unavailable".into())
    }

    /// A project image layer directory at the source's head (ADR 0062);
    /// `None` when the directory is absent.
    async fn image_layer_snapshot(
        &self,
        _source: &flotilla_resources::CharterSource,
    ) -> Result<Option<flotilla_charter::charter_store::LayerDirectorySnapshot>, String> {
        Err("image layer inspection is unavailable".into())
    }

    /// Retire charter object caches unused for the retention window (#2743).
    /// Inspectors without a cache have nothing to retire.
    async fn retire_unused_charter_caches(&self) -> Result<Vec<PathBuf>, String> {
        Ok(Vec::new())
    }

    async fn inspect_path(&self, path: &Path, remote: Option<&str>) -> Result<RepositoryInspection, String>;

    /// Enumerate every local checkout that belongs to an inspected repository.
    ///
    /// Test and non-git inspectors may only know about the checkout used to
    /// establish repository identity. Git-backed inspection overrides this to
    /// include every worktree.
    async fn inspect_checkouts(&self, inspection: &RepositoryInspection) -> Result<Vec<LocalCheckoutInspection>, String> {
        Ok(vec![inspection.checkout.clone()])
    }

    async fn resolve_remote(&self, remote: &str) -> Result<RepositorySpec, String> {
        RepositorySpec::remote(remote)
    }

    async fn verify_continuity(&self, _path: &Path, _previous: &RepositorySpec) -> RepositoryContinuity {
        RepositoryContinuity::Unproven { evidence: "repository inspector cannot compare Git history".to_string() }
    }

    /// The `project.yaml` in directory `path` of a checkout: its root, or a directory inside it
    /// (#4792), whose repository is the checkout's.
    async fn inspect_project_declaration(&self, path: &Path) -> Result<ProjectDeclarationInspection, String> {
        let repository = self.inspect_path(path, None).await?;
        let physical = |path: &Path| std::fs::canonicalize(path).map_err(|error| format!("resolve {}: {error}", path.display()));
        let directory = declaration_directory_in(&physical(&repository.checkout.path)?, &physical(path)?)?;
        let declaration_path = repository.checkout.path.join(flotilla_charter::project_declaration::declaration_file(directory.as_deref()));
        let yaml = std::fs::read_to_string(&declaration_path).map_err(|error| format!("read {}: {error}", declaration_path.display()))?;
        Ok(ProjectDeclarationInspection { commit: repository.checkout.git_ref.clone(), repository, yaml, directory })
    }

    /// The commit of `branch` as `checkout` last fetched it from the remote that names its
    /// repository, or of its own `branch` where it has no remote. Nothing is fetched, and the
    /// checkout's `HEAD` and working tree play no part (#4293).
    ///
    /// An inspector without Git knows one revision of a checkout.
    async fn fetched_head(&self, checkout: &Path, _branch: &str) -> Result<String, String> {
        Ok(self.inspect_path(checkout, None).await?.checkout.git_ref)
    }

    /// The `project.yaml` in `directory` of the checkout's repository (its root for none), as
    /// `commit` holds it.
    ///
    /// An inspector without Git knows one revision of a checkout.
    async fn project_declaration_at(
        &self,
        checkout: &Path,
        directory: Option<&str>,
        _commit: &str,
    ) -> Result<ProjectDeclarationInspection, String> {
        self.inspect_project_declaration(&checkout.join(directory.unwrap_or_default())).await
    }

    async fn inspect_operational_entries(&self, path: &Path) -> Result<OperationalEntriesInspection, String> {
        let repository = self.inspect_path(path, None).await?;
        let (commit, files) = self.operational_entry_files_at(&repository.checkout.path).await?;
        Ok(OperationalEntriesInspection { source_root: None, commit, repository, files })
    }

    /// Read the committed operational entry candidates of a checkout whose
    /// repository identity the caller has already established. Returns the
    /// commit read and its files.
    ///
    /// Non-git inspectors walk the checkout's files; git-backed inspection
    /// overrides this to read blobs at `HEAD`.
    async fn operational_entry_files_at(&self, checkout: &Path) -> Result<(String, Vec<OperationalEntryFile>), String> {
        let repository = self.inspect_path(checkout, None).await?;
        let path = repository.checkout.path.clone();
        let mut files =
            flotilla_provider_runtime::probe::blocking("operational entries", flotilla_provider_runtime::probe::PROBE_TIMEOUT, move || {
                let mut files = Vec::new();
                collect_operational_entry_files(&path, &path, &mut files)?;
                Ok(files)
            })
            .await?;
        files.sort_by(|left, right| left.path.cmp(&right.path));
        Ok((repository.checkout.git_ref, files))
    }

    /// [`Self::operational_entry_files_at`], as `commit` holds them.
    ///
    /// An inspector without Git knows one revision of a checkout.
    async fn operational_entry_files_of(&self, checkout: &Path, _commit: &str) -> Result<Vec<OperationalEntryFile>, String> {
        Ok(self.operational_entry_files_at(checkout).await?.1)
    }
}

/// Committed ops declarations readable on this host, for candidate-side
/// pre-roll validation.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OperationalEntryInventory {
    pub entries: Vec<OperationalEntryFile>,
    /// Ops members with no checkout on this host, and checkouts that cannot be
    /// inspected here, with the reason. The daemon refuses to load these sources
    /// here, so their entries cannot change this host's behaviour; they are
    /// validated on the hosts that hold a checkout.
    #[serde(default)]
    pub unavailable: Vec<String>,
}

/// Export the committed declaration inputs without parsing them with the running
/// daemon. A pre-roll candidate applies its own parser to this inventory.
///
/// An ops member bound to a charter store is read on its binding host. Any other
/// ops member is read only at its Project's home, which alone materializes it
/// (`ProjectService::materialize_project_declaration`), so a replica Project's
/// unbound members are reported as validated at that home.
pub async fn inspect_project_ops_entries(
    projects: &[ReadResourceObject<Project>],
    paths: &BTreeMap<RepositoryKey, Vec<PathBuf>>,
    inspector: &dyn RepositoryInspector,
) -> Result<OperationalEntryInventory, String> {
    let mut inventory = OperationalEntryInventory::default();
    for read in projects {
        let project = &read.object;
        for member in project.spec.repositories.iter().filter(|member| member.roles.contains(&ProjectRepositoryRole::Ops)) {
            if let Some(binding) = &member.charter_store {
                if !inspector.owns_charter(&binding.host) {
                    continue;
                }
                let snapshot = inspector.charter_snapshot(&binding.source).await?;
                inventory.entries.extend(snapshot.files.into_iter().map(|(path, contents)| OperationalEntryFile {
                    path: format!("{}/{}/{}/{}", project.metadata.namespace, project.metadata.name, member.repo, path),
                    contents,
                }));
                continue;
            }
            if let ResourceProvenance::Replica { origin_root, .. } = &read.provenance {
                inventory.unavailable.push(format!(
                    "Project/{}: ops member {} is materialized only at the project's home {origin_root}",
                    project.metadata.name,
                    member.alias.as_deref().unwrap_or(&member.repo.0)
                ));
                continue;
            }
            let uninspectable = |path: &Path, error: String| {
                format!(
                    "Project/{}: ops member {} checkout {} cannot be inspected: {error}",
                    project.metadata.name,
                    member.alias.as_deref().unwrap_or(&member.repo.0),
                    path.display()
                )
            };
            let mut candidates = paths.get(&member.repo).cloned().unwrap_or_default();
            candidates.sort();
            candidates.dedup();
            let path = match candidates.as_slice() {
                [path] => path.clone(),
                [] => {
                    inventory.unavailable.push(format!(
                        "Project/{}: ops member {} has no checkout on this host",
                        project.metadata.name,
                        member.alias.as_deref().unwrap_or(&member.repo.0)
                    ));
                    continue;
                }
                _ => {
                    let mut main_paths = Vec::new();
                    for path in candidates {
                        match inspector.inspect_path(&path, None).await {
                            Ok(inspection) if inspection.checkout.is_main => main_paths.push(path),
                            Ok(_) => {}
                            Err(error) => inventory.unavailable.push(uninspectable(&path, error)),
                        }
                    }
                    match main_paths.as_slice() {
                        [path] => path.clone(),
                        // Several branch checkouts (such as convoy worktrees) and none
                        // on main: the hosts holding the main checkout validate it.
                        [] => {
                            inventory.unavailable.push(format!(
                                "Project/{}: ops member {} has no main checkout on this host",
                                project.metadata.name,
                                member.alias.as_deref().unwrap_or(&member.repo.0)
                            ));
                            continue;
                        }
                        _ => {
                            return Err(format!(
                                "Project/{}: ops member {} has no unambiguous main checkout",
                                project.metadata.name, member.repo
                            ))
                        }
                    }
                }
            };
            // The member's identity already selected this checkout, so read its
            // committed entries without re-deriving identity, which refuses a
            // checkout whose remotes are ambiguous without a tracked branch.
            let source = match inspector.operational_entry_files_at(&path).await {
                Ok((_, source)) => source,
                Err(error) => {
                    inventory.unavailable.push(uninspectable(&path, error));
                    continue;
                }
            };
            let directory = crate::project_ops::charter_directory(project, &member.repo)?;
            for mut file in source.into_iter().filter(|file| in_declaration_directory(directory.as_deref(), &file.path)) {
                file.path = format!(
                    "{}/{}/{}/{}",
                    project.metadata.namespace,
                    project.metadata.name,
                    member.alias.as_deref().unwrap_or(&member.repo.0),
                    file.path
                );
                inventory.entries.push(file);
            }
        }
    }
    Ok(inventory)
}

pub fn collect_operational_entry_files(root: &Path, directory: &Path, files: &mut Vec<OperationalEntryFile>) -> Result<(), String> {
    let entries = std::fs::read_dir(directory).map_err(|error| format!("read {}: {error}", directory.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("read {}: {error}", directory.display()))?;
        let path = entry.path();
        if path.file_name().is_some_and(|name| name == ".git") {
            continue;
        }
        if path.is_dir() {
            collect_operational_entry_files(root, &path, files)?;
        } else if let Ok(contents) = std::fs::read_to_string(&path) {
            let relative = path.strip_prefix(root).expect("walked paths remain beneath root").to_string_lossy().replace('\\', "/");
            files.push(OperationalEntryFile { path: relative, contents });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use flotilla_resources::{ObjectMeta, ProjectRepositorySpec, ProjectSpec, ResourceObject};

    use super::*;

    // Behaviour (#4792): a target names its directory relative to its checkout, none for the root,
    // and an entry lies in a directory only beneath it, never in a sibling sharing its prefix.
    #[test]
    fn a_declaration_directory_is_relative_to_its_checkout() {
        let checkout = Path::new("/srv/ops");
        assert_eq!(declaration_directory_in(checkout, checkout), Ok(None));
        assert_eq!(declaration_directory_in(checkout, &checkout.join("teams/porthole")), Ok(Some("teams/porthole".into())));
        assert!(declaration_directory_in(checkout, Path::new("/srv/other")).is_err());
        assert!(in_declaration_directory(None, "porthole-old/entry.md"));
        assert!(in_declaration_directory(Some("porthole"), "porthole/entry.md"));
        assert!(!in_declaration_directory(Some("porthole"), "porthole-old/entry.md"));
        assert!(!in_declaration_directory(Some("porthole"), "entry.md"));
    }

    /// Identifies every path as a main checkout of one repository; entries are walked from disk.
    struct CheckoutInspector;

    #[async_trait]
    impl RepositoryInspector for CheckoutInspector {
        async fn inspect_path(&self, path: &Path, _: Option<&str>) -> Result<RepositoryInspection, String> {
            Ok(RepositoryInspection {
                spec: RepositorySpec::remote("https://github.com/example/ops")?,
                checkout: LocalCheckoutInspection::builder()
                    .path(path.to_path_buf())
                    .host_ref("here".into())
                    .git_ref("main".into())
                    .is_main(true)
                    .build(),
                transport_url: None,
                replaces_prior_repository: false,
            })
        }
    }

    fn ops_project(name: &str, provenance: ResourceProvenance) -> ReadResourceObject<Project> {
        let spec = ProjectSpec::builder()
            .display_name(name.to_string())
            .default_workflow_ref("default".to_string())
            .repositories(vec![ProjectRepositorySpec {
                charter_store: None,
                repo: RepositoryKey("ops".into()),
                alias: Some("ops".into()),
                roles: BTreeSet::from([ProjectRepositoryRole::Ops]),
                subpath: None,
                subpaths: Vec::new(),
                default_branch: None,
            }])
            .build();
        let metadata = ObjectMeta {
            name: name.into(),
            namespace: "flotilla".into(),
            resource_version: "1".into(),
            labels: BTreeMap::new(),
            annotations: BTreeMap::new(),
            owner_references: Vec::new(),
            finalizers: Vec::new(),
            deletion_timestamp: None,
            creation_timestamp: flotilla_store_testkit::fixed_now(),
            merge: None,
        };
        ReadResourceObject { object: ResourceObject { metadata, spec, status: None }, provenance }
    }

    // Only a Project's home materializes its unbound ops members, so a host holding a checkout
    // of another home's ops repository (a convoy's worktree, say) exports nothing from it for
    // the pre-roll gate: what that checkout's branch says never reaches this host's daemon.
    #[tokio::test]
    async fn unbound_ops_members_are_inventoried_only_at_the_projects_home() {
        let checkout = tempfile::tempdir().expect("ops checkout");
        std::fs::create_dir(checkout.path().join("ops")).expect("ops directory");
        std::fs::write(checkout.path().join("ops/governor.md"), "---\nkind: workflow_template\nname: governor\n---\n").expect("ops entry");
        let paths = BTreeMap::from([(RepositoryKey("ops".into()), vec![checkout.path().to_path_buf()])]);
        let replica = ResourceProvenance::Replica {
            origin_root: flotilla_protocol::NodeId::new("home"),
            last_synced_at: flotilla_store_testkit::fixed_now(),
        };

        let homed = inspect_project_ops_entries(&[ops_project("homed", ResourceProvenance::Local)], &paths, &CheckoutInspector)
            .await
            .expect("homed inventory");
        assert_eq!(homed.entries.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), ["flotilla/homed/ops/ops/governor.md"]);
        assert!(homed.unavailable.is_empty(), "{:?}", homed.unavailable);

        let elsewhere =
            inspect_project_ops_entries(&[ops_project("elsewhere", replica)], &paths, &CheckoutInspector).await.expect("replica inventory");
        assert!(elsewhere.entries.is_empty(), "{:?}", elsewhere.entries);
        assert_eq!(elsewhere.unavailable, ["Project/elsewhere: ops member ops is materialized only at the project's home home"]);
    }

    // An ops member's checkout whose path is gone (#4202) is reported unavailable with the reason,
    // and the rest of the inventory is still read: whether the member has another checkout, whose
    // entries are then its own, or none.
    #[tokio::test]
    async fn an_inventory_reports_a_missing_checkout_and_carries_on() {
        /// Refuses a path that is not there, as real inspection does.
        struct PresentCheckouts;

        #[async_trait]
        impl RepositoryInspector for PresentCheckouts {
            async fn inspect_path(&self, path: &Path, remote: Option<&str>) -> Result<RepositoryInspection, String> {
                std::fs::canonicalize(path).map_err(|error| format!("resolve {}: {error}", path.display()))?;
                CheckoutInspector.inspect_path(path, remote).await
            }
        }

        let root = tempfile::tempdir().expect("checkouts");
        let (present, gone) = (root.path().join("present"), root.path().join("gone"));
        std::fs::create_dir(&present).expect("checkout");
        std::fs::write(present.join("governor.md"), "---\nkind: workflow_template\nname: governor\n---\n").expect("ops entry");
        let mut elsewhere = ops_project("elsewhere", ResourceProvenance::Local);
        elsewhere.object.spec.repositories[0].repo = RepositoryKey("other".into());
        let projects = [elsewhere, ops_project("homed", ResourceProvenance::Local)];
        let paths = BTreeMap::from([
            (RepositoryKey("ops".into()), vec![present.clone(), gone.clone()]),
            (RepositoryKey("other".into()), vec![gone.clone()]),
        ]);

        let inventory = inspect_project_ops_entries(&projects, &paths, &PresentCheckouts).await.expect("inventory");
        assert_eq!(inventory.entries.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), ["flotilla/homed/ops/governor.md"]);
        assert_eq!(inventory.unavailable.len(), 2, "{:?}", inventory.unavailable);
        for (project, unavailable) in ["elsewhere", "homed"].into_iter().zip(&inventory.unavailable) {
            assert!(unavailable.contains(project) && unavailable.contains(&format!("resolve {}", gone.display())), "{unavailable}");
        }
    }
}
