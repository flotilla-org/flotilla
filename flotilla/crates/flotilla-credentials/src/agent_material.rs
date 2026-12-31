//! What a crew's harness needs of its home and its skills: which directory of the requester's own
//! it runs in, on the account bound to it, and the generation's skill sources.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use flotilla_provider_runtime::EnvVars;

use crate::skill_trees::{inspect_skill_sources, SkillTree, SkillTreeError};

pub const FLOTILLA_SKILLS_DIR_ENV: &str = "FLOTILLA_SKILLS_DIR";

/// The home variable and directory name a harness's crews use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HarnessHome {
    /// The variable that points the harness at its home (`CLAUDE_CONFIG_DIR`).
    pub variable: &'static str,
    /// The harness's directory name inside a requester's home (`claude`), as its account's
    /// provisioner names it.
    pub name: &'static str,
}

impl HarnessHome {
    pub const CLAUDE: Self = Self { variable: "CLAUDE_CONFIG_DIR", name: "claude" };
    pub const CODEX: Self = Self { variable: "CODEX_HOME", name: "codex" };
    pub const OPENCODE: Self = Self { variable: "OPENCODE_CONFIG_DIR", name: "opencode" };
}

/// The harnesses whose crews each run in their requester's own home, on the account bound to it.
pub struct AgentMaterialRegistry {
    homes: BTreeMap<&'static str, HarnessHome>,
    skills: SkillBundle,
}

impl AgentMaterialRegistry {
    pub fn new(env: Arc<dyn EnvVars>) -> Self {
        let skills = SkillBundle::new(env.get(FLOTILLA_SKILLS_DIR_ENV).map(PathBuf::from));
        let mut homes =
            BTreeMap::from([("claude-code", HarnessHome::CLAUDE), ("codex", HarnessHome::CODEX), ("opencode", HarnessHome::OPENCODE)]);
        // The canary exercises normal skill staging without login material.
        // Its private config home uses the same layout as Claude crews.
        if env.get("FLOTILLA_FLEET_CANARY").as_deref() == Some("1") {
            homes.insert("fleet-canary", HarnessHome::CLAUDE);
        }
        Self { homes, skills }
    }

    /// Runs the crews of `harness` in `home`: the account their requester is bound to is delivered
    /// for that home (#3907). A harness this registry already has a home for keeps it.
    pub fn with_home(mut self, harness: &'static str, home: HarnessHome) -> Self {
        self.homes.entry(harness).or_insert(home);
        self
    }

    /// Refuses a contained agent before its container exists when this generation declares no
    /// usable skill supply.
    pub async fn prepare(&self, required_adapters: &BTreeSet<String>) -> Result<(), String> {
        match required_adapters.iter().any(|adapter| self.homes.contains_key(adapter.as_str())) {
            true => self.skills.prepare().await,
            false => Ok(()),
        }
    }

    /// The home a crew of `adapter` runs in, when this registry manages its material.
    pub fn harness_home(&self, adapter: &str) -> Option<HarnessHome> {
        self.homes.get(adapter).copied()
    }

    /// A crew's frozen skill selection, resolved once against this generation's
    /// authorized sources (ADR 0052): the tree the access layer delivers into the
    /// crew's home, and the sources its archive is built from.
    pub async fn skill_tree(&self, selected: &[flotilla_resources::SkillCatalogEntry]) -> Result<SkillTree, SkillTreeError> {
        SkillTree::resolve(self.skills.source.as_deref(), selected).await
    }
}

/// The generation's skill supply. Only its manifest is read, on the daemon
/// host; the trees are fetched there and pushed at launch (#3663).
#[derive(Debug, Clone)]
struct SkillBundle {
    source: Option<PathBuf>,
}

impl SkillBundle {
    fn new(source: Option<PathBuf>) -> Self {
        Self { source }
    }

    fn path(&self) -> Result<&Path, String> {
        self.source
            .as_deref()
            .ok_or_else(|| format!("contained agent requires generation-pinned skill sources declared by {FLOTILLA_SKILLS_DIR_ENV}"))
    }

    /// Refuse a contained agent before its container exists when the
    /// generation declares no usable skill supply.
    async fn prepare(&self) -> Result<(), String> {
        let source = self.path()?.to_path_buf();
        tokio::task::spawn_blocking(flotilla_store::load_metrics::carry(move || inspect_skill_sources(&source)))
            .await
            .map_err(|error| format!("inspect generation-pinned skill bundle task failed: {error}"))?
            .map(drop)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use flotilla_discovery_testkit::TestEnvVars;

    use super::*;
    use crate::skill_trees::SKILL_BUNDLE_MANIFEST;

    fn write_skill_sources(root: &Path) -> PathBuf {
        let skills = root.join("generation/skills");
        std::fs::create_dir_all(&skills).expect("create skill bundle");
        std::fs::write(
            skills.join(SKILL_BUNDLE_MANIFEST),
            r#"{"schema_version":5,"sources":[{"name":"mattpocock-skills","repository":"https://github.com/flotilla-org/mattpocock-skills.git","revision":"1111111111111111111111111111111111111111","credential":"github-skills-fork"},{"name":"rjw-skills","repository":"https://github.com/rjwittams/rjw-skills.git","revision":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","paths":["plugins/rjw-sdlc/skills"]}]}"#,
        )
        .expect("write skill bundle manifest");
        skills
    }

    #[tokio::test]
    async fn missing_generation_skill_sources_fail_before_agent_container_creation() {
        let registry = AgentMaterialRegistry::new(Arc::new(TestEnvVars::new([("HOME", "/home/crew")])));

        for harness in ["claude-code", "codex", "opencode"] {
            let error = registry.prepare(&BTreeSet::from([harness.to_string()])).await.expect_err("no pinned skill sources");
            assert!(error.contains(FLOTILLA_SKILLS_DIR_ENV), "unexpected failure: {error}");
        }
        registry.prepare(&BTreeSet::from(["unmanaged".to_string()])).await.expect("a harness with no home needs no skills");
    }

    // The canary must stage ordinary skills without a model login, and must have no home in
    // ordinary daemon registries.
    #[tokio::test]
    async fn canary_material_is_opt_in() {
        let temp = tempfile::tempdir().expect("tempdir");
        let skills = write_skill_sources(temp.path()).display().to_string();
        let ordinary = AgentMaterialRegistry::new(Arc::new(TestEnvVars::new([(FLOTILLA_SKILLS_DIR_ENV, skills.clone())])));
        assert_eq!(ordinary.harness_home("fleet-canary"), None);
        let canary = AgentMaterialRegistry::new(Arc::new(TestEnvVars::new([
            (FLOTILLA_SKILLS_DIR_ENV, skills),
            ("FLOTILLA_FLEET_CANARY", "1".into()),
        ])));
        canary.prepare(&BTreeSet::from(["fleet-canary".to_string()])).await.expect("no model login is required");
        assert_eq!(canary.harness_home("fleet-canary"), Some(HarnessHome::CLAUDE));
    }
}
