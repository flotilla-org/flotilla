//! The provenance keys the old store's definition writers stamp as labels and annotations: the
//! manifest reconciler, charter delegation, project operations and project image layers. They are
//! declared here, below every writer, so the cut-over import (#3824 layer 2b) maps them onto a
//! definition's typed origin with the writers' own keys. They go with the old store.

pub const MANIFEST_MANAGED_BY_VALUE: &str = "manifest";
pub const MANIFEST_SOURCE_ANNOTATION: &str = "flotilla.work/manifest-source";
pub const MANIFEST_PATH_ANNOTATION: &str = "flotilla.work/manifest-path";
pub const MANIFEST_REVISION_ANNOTATION: &str = "flotilla.work/manifest-revision";
pub const MANIFEST_RECONCILER_ROOT_ANNOTATION: &str = "flotilla.work/manifest-reconciler-root";
pub const CHARTER_SOURCE_ANNOTATION: &str = "flotilla.work/charter-source";
pub const CHARTER_REVISION_ANNOTATION: &str = "flotilla.work/charter-revision";
pub const CHARTER_SCOPE_ANNOTATION: &str = "flotilla.work/charter-scope";
pub const MATERIALIZED_PROJECT_ANNOTATION: &str = "flotilla.work/materialized-project";
pub const SOURCE_REPOSITORY_ANNOTATION: &str = "flotilla.work/source-repository";
pub const SOURCE_COMMIT_ANNOTATION: &str = "flotilla.work/source-commit";
pub const SOURCE_ENTRY_PATH_ANNOTATION: &str = "flotilla.work/source-entry-path";
/// The fields, comma-separated, that the operational entry a definition was read from holds and
/// this build does not declare. It carries them to the definition's write, which logs them; like
/// the entry path, it is not stored.
pub const IGNORED_FIELDS_ANNOTATION: &str = "flotilla.work/ignored-fields";
pub const PROJECT_IMAGE_MANAGER: &str = "project-image";
/// The managed-by value of the FulfilmentKinds a daemon seeds for its own host.
pub const SEEDING_MANAGER: &str = "seeding";

/// Repository's provenance keys (#3824 layer 3a): the project whose operational entries declare a
/// repository's verification commands, those entries' provenance, and the record a forge-split
/// sweep merged a repository into. Declared here for the import, below every writer.
pub const VERIFICATION_PROJECT_ANNOTATION: &str = "flotilla.work/verification-command-project";
pub const VERIFICATION_PROVENANCE_ANNOTATION: &str = "flotilla.work/verification-command-provenance";
pub const SUPERSEDED_BY_ANNOTATION: &str = "flotilla.work/superseded-by";

/// Project's provenance keys (#3824 layer 3b): the repository, commit and file of the
/// `project.yaml` declaration project operations materialised a Project from, and the managed-by
/// value of a Project generated for a whole repository. Moved here from `flotilla-charter` and
/// project operations for the import, below every writer.
pub const BOOTSTRAP_REPOSITORY_ANNOTATION: &str = "flotilla.work/project-bootstrap-repository";
pub const BOOTSTRAP_COMMIT_ANNOTATION: &str = "flotilla.work/project-bootstrap-commit";
pub const DECLARATION_FILE_ANNOTATION: &str = "flotilla.work/project-declaration-file";
/// The name of a Project declaration's file. A declaration at its repository's root is this file,
/// which `DECLARATION_FILE_ANNOTATION` holds as it is; one in a directory of its repository is
/// that directory's file of this name, which the annotation holds as `<directory>/project.yaml`
/// (#4792).
pub const DECLARATION_FILE: &str = "project.yaml";

/// The declaration file, relative to its repository's root, of a declaration in `directory`, or at
/// the root for none.
pub fn declaration_file(directory: Option<&str>) -> String {
    match directory {
        Some(directory) => format!("{directory}/{DECLARATION_FILE}"),
        None => DECLARATION_FILE.to_owned(),
    }
}

/// The directory, relative to its repository's root, of declaration file `file` (a
/// `DECLARATION_FILE_ANNOTATION` value): none for a declaration at the root. A value that does not
/// name a `project.yaml` is refused with what it holds.
pub fn declaration_directory(file: &str) -> Result<Option<String>, String> {
    if file == DECLARATION_FILE {
        return Ok(None);
    }
    match file.strip_suffix(DECLARATION_FILE).and_then(|directory| directory.strip_suffix('/')) {
        Some(directory) if !directory.is_empty() && !directory.starts_with('/') => Ok(Some(directory.to_owned())),
        _ => Err(format!("declaration file `{file}` is not a {DECLARATION_FILE} relative to its repository's root")),
    }
}
pub const WHOLE_REPOSITORY_PROJECT_MANAGER: &str = "whole-repository-project";

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour (#4792): a declaration's file names its directory, and the root's names none; a
    // value naming no `project.yaml` beneath the root is refused.
    #[test]
    fn a_declaration_file_names_its_directory() {
        for directory in [None, Some("porthole"), Some("ops/porthole")] {
            assert_eq!(declaration_directory(&declaration_file(directory)), Ok(directory.map(str::to_owned)));
        }
        for refused in ["", "/project.yaml", "porthole/other.yaml", "porthole-project.yaml", "/abs/project.yaml"] {
            assert!(declaration_directory(refused).is_err(), "{refused}");
        }
    }
}
