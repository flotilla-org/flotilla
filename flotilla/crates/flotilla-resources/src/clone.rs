use serde::{Deserialize, Serialize};

use crate::RepositoryKey;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
pub struct CloneSpec {
    pub repo_ref: RepositoryKey,
    pub url: String,
    pub env_ref: String,
    pub path: String,
}
