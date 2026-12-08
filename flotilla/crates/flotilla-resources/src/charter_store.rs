//! Revisioned inputs to charter reconciliation. Branch bindings also provide the
//! identity needed by future write-through and branch promotion.
use std::path::{Component, Path};

use flotilla_schema::{Stored, Text};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Stored)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CharterSource {
    #[store(code = "rp")]
    Repository {
        repo: Text,
        branch: Text,
        #[serde(default)]
        path: Text,
    },
    #[store(code = "ld")]
    LocalDirectory { directory: Text },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CharterStoreBinding {
    pub host: String,
    pub source: CharterSource,
}

impl CharterSource {
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Repository { repo, branch, path } => {
                if repo.trim().is_empty() || repo.starts_with('-') {
                    return Err("charter repository must be nonempty and cannot start with '-'".into());
                }
                if repo.split_once("::").is_some_and(|(helper, _)| !helper.contains('/') && !helper.contains(':')) {
                    return Err("charter repository cannot use an external transport helper".into());
                }
                if branch.trim().is_empty() || branch.starts_with('-') || branch.starts_with("refs/") {
                    return Err("charter branch must be a branch name".into());
                }
                if Path::new(path.as_str()).components().any(|part| !matches!(part, Component::Normal(_) | Component::CurDir)) {
                    return Err("charter path must stay within the repository".into());
                }
            }
            Self::LocalDirectory { directory } => {
                if !Path::new(directory.as_str()).is_absolute() {
                    return Err("local charter directory must be absolute".into());
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Transport glue: local repositories are supported, external helpers are not.
    #[test]
    fn repository_transports_exclude_external_helpers() {
        for repo in ["ext::sh -c command", "custom::destination", " ext::x"] {
            assert!(CharterSource::Repository { repo: repo.into(), branch: "main".into(), path: Text::default() }.validate().is_err());
        }
        for repo in ["/tmp/source", "file:///tmp/source", "https://github.com/example/source", "ssh://[::1]/source"] {
            assert!(CharterSource::Repository { repo: repo.into(), branch: "main".into(), path: Text::default() }.validate().is_ok());
        }
    }
}

/// Opt-in registration pointer. Inline inputs travel with their registration;
/// repository inputs are fetched at one immutable branch head on the fleet home.
/// Contents use ordinary resource documents or existing ops Markdown entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CharterPointer {
    Inline {
        #[serde(default)]
        documents: Vec<serde_json::Value>,
        #[serde(default)]
        files: std::collections::BTreeMap<String, String>,
    },
    Repository {
        repo: String,
        branch: String,
        #[serde(default)]
        path: String,
    },
}

impl CharterPointer {
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Repository { repo, branch, path } => {
                CharterSource::Repository { repo: repo.as_str().into(), branch: branch.as_str().into(), path: path.as_str().into() }
                    .validate()
            }
            Self::Inline { files, .. } => {
                for path in files.keys() {
                    if path.is_empty() || Path::new(path).components().any(|part| !matches!(part, Component::Normal(_))) {
                        return Err("inline charter file path must stay within the charter".into());
                    }
                }
                Ok(())
            }
        }
    }
}
