use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildInfo {
    pub version: String,
    pub git_sha: Option<String>,
    /// Whether tracked files were modified at build time; None without Git.
    pub dirty: Option<bool>,
    pub profile: String,
    pub opt_level: String,
    pub target: String,
    pub protocol_version: u16,
    pub ghostty_vt: bool,
    /// Empty for older binaries; consumers must require `launch_env_clear`.
    #[serde(default)]
    pub capabilities: Vec<String>,
}

impl fmt::Display for BuildInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sha = self.git_sha.as_deref().unwrap_or("unknown");
        let short_sha: String = sha.chars().take(12).collect();
        let dirty = match self.dirty {
            Some(true) => "-dirty",
            Some(false) => "",
            None => " (dirty unknown)",
        };
        write!(
            f,
            "{} ({}{}, {}, opt {}, {}, protocol {}, vt {})",
            self.version,
            short_sha,
            dirty,
            self.profile,
            self.opt_level,
            self.target,
            self.protocol_version,
            if self.ghostty_vt { "ghostty" } else { "passthrough" }
        )
    }
}
