//! Find the guest build of an installed release by its catalog. The installer verified every
//! file against that catalog, so nothing here reads one. Controller-native binaries never
//! participate in this lookup. What the build must contain comes from this release's
//! composition declaration ([`crate::composition`]), never from the catalog.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use crate::platform::Platform;
use rigging_pinned_file::PinnedFile;
use serde::Deserialize;

use crate::{
    composition::{self, Composition, Source},
    tools::Version,
};

const PREFIX: &str = "share/flotilla/guest-tools";
const TREE: &str = "share/flotilla/guest-tools/linux-amd64";

#[derive(Deserialize)]
struct Catalog {
    schema_version: u32,
    sources: BTreeMap<String, String>,
    cohort: String,
    platforms: BTreeMap<String, Entry>,
    /// Absent when the release built its own agent.
    #[serde(default)]
    tools_image: Option<String>,
}
#[derive(Deserialize)]
struct Entry {
    root: String,
    files: Vec<File>,
}
#[derive(Deserialize)]
struct File {
    path: String,
    sha256: String,
}

#[derive(Clone)]
pub struct GuestTools {
    root: PathBuf,
    composition: &'static Composition,
    version: Version,
    /// Read once for every vessel of this build: clones share it.
    agent: PinnedFile,
    /// The drydock tools image the agent came from: a vessel that starts from
    /// it already holds the agent's bytes.
    tools_image: Option<String>,
}
impl GuestTools {
    pub fn installed(platform: &Platform) -> Result<Self, String> {
        if platform != &linux_amd64() {
            return Err(format!("guest platform {platform}: NoPlatformBuild: only linux/amd64 is admitted"));
        }
        // Installed generations are immutable; a fleet roll restarts the daemon.
        static INSTALLED: std::sync::OnceLock<Result<GuestTools, String>> = std::sync::OnceLock::new();
        INSTALLED.get_or_init(|| Self::select(&installed_generation()?, &Platform::current(), platform)).clone()
    }
    /// The tools image the installed release names. None when it names none, or
    /// when this build is not in a release; an error when it is in one whose
    /// guest build is refused.
    pub fn installed_tools_image() -> Result<Option<String>, String> {
        named_tools_image(&installed_generation()?, Self::installed(&linux_amd64()))
    }
    /// The controller is admitted separately; only the recorded guest selects bytes.
    pub fn select(generation: &Path, controller: &Platform, guest: &Platform) -> Result<Self, String> {
        if controller != &linux_amd64() && controller != &Platform::new("darwin", "arm64") {
            return Err(format!("guest platform {guest}: unsupported controller {controller}"));
        }
        Self::resolve(generation, guest)
    }
    pub fn resolve(generation: &Path, platform: &Platform) -> Result<Self, String> {
        Self::resolve_with(generation, platform, composition::flotilla_tools())
    }
    /// `generation`'s guest build, whose catalog must hold what `composition` declares.
    pub fn resolve_with(generation: &Path, platform: &Platform, composition: &'static Composition) -> Result<Self, String> {
        let refuse = |message: String| format!("guest platform {platform}: {message}");
        if platform != &linux_amd64() {
            return Err(refuse("NoPlatformBuild: only linux/amd64 is admitted".into()));
        }
        let read = |path: &Path| fs::read(path).map_err(|e| refuse(format!("missing or unreadable artifact {}: {e}", path.display())));
        let catalog_path = generation.join(PREFIX).join("catalog.json");
        if !catalog_path.is_file() {
            return Err(refuse("NoPlatformBuild: installed generation has no compatible guest catalog".into()));
        }
        let catalog: Catalog = serde_json::from_slice(&read(&catalog_path)?).map_err(|e| refuse(format!("invalid catalog: {e}")))?;
        let manifest: serde_json::Value =
            serde_json::from_slice(&read(&generation.join("manifest.json"))?).map_err(|e| refuse(e.to_string()))?;
        let outer: serde_json::Value =
            serde_json::from_slice(&read(&generation.join(".generation.json"))?).map_err(|e| refuse(e.to_string()))?;
        let sources = serde_json::to_value(&catalog.sources).map_err(|e| refuse(e.to_string()))?;
        let cohort = outer["source_run"]["api_run_id"].as_u64().map(|id| id.to_string());
        if catalog.schema_version != 1
            || catalog.sources.len() != 4
            || manifest["sources"] != sources
            || outer["sources"] != sources
            || cohort.as_deref() != Some(catalog.cohort.as_str())
            || manifest["guest_tools_cohort"] != catalog.cohort
        {
            return Err(refuse("inconsistent generation cohort or source pins".into()));
        }
        if catalog.platforms.len() != 1 {
            return Err(refuse("unsupported catalog matrix".into()));
        }
        let entry = catalog.platforms.get("linux/amd64").ok_or_else(|| refuse("NoPlatformBuild: catalog lacks linux/amd64".into()))?;
        if entry.root != TREE {
            return Err(refuse("incompatible guest library layout".into()));
        }
        let root = generation.join(&entry.root);
        let mut declared = BTreeSet::new();
        let mut published = Vec::new();
        for file in &entry.files {
            let path = Path::new(&file.path);
            if path.components().any(|part| !matches!(part, std::path::Component::Normal(_))) || !declared.insert(file.path.clone()) {
                return Err(refuse(format!("unsafe or duplicate artifact {}", file.path)));
            }
            let member = owner(composition, &file.path).ok_or_else(|| refuse(format!("undeclared artifact {}", file.path)))?;
            if let Some(install) = &member.install {
                let install = match &member.source {
                    Source::File(_) => PathBuf::from(install),
                    Source::Tree(tree) => Path::new(install).join(path.strip_prefix(tree).expect("a tree's member lies in it")),
                };
                published.push((install, root.join(path), file.sha256.clone()));
            }
        }
        for member in &composition.members {
            let required: Vec<String> = match &member.source {
                Source::File(file) => vec![file.clone()],
                Source::Tree(tree) => member.requires.iter().map(|entry| format!("{tree}/{}", entry.path)).collect(),
            };
            if let Some(missing) = required.into_iter().find(|name| !declared.contains(name)) {
                return Err(refuse(format!("missing {} artifact {missing}", member.role)));
            }
        }
        let agent = PinnedFile::new(root.join(file_of(composition, composition::role::AGENT)));
        Ok(Self { root, composition, version: Version::new(composition, published), agent, tools_image: catalog.tools_image })
    }
    /// The file a typed caller needs, by its declared role.
    pub fn file(&self, role: &str) -> PathBuf {
        self.root.join(file_of(self.composition, role))
    }
    /// Every file member, by role.
    pub fn files(&self) -> std::collections::BTreeMap<String, PathBuf> {
        self.composition
            .members
            .iter()
            .filter_map(|member| match &member.source {
                Source::File(file) => Some((member.role.clone(), self.root.join(file))),
                Source::Tree(_) => None,
            })
            .collect()
    }
    pub fn composition(&self) -> &'static Composition {
        self.composition
    }
    /// What vessels are given of it, and the name that says so.
    pub fn version(&self) -> &Version {
        &self.version
    }
    pub fn agent(&self) -> &PinnedFile {
        &self.agent
    }
}

fn file_of<'a>(composition: &'a Composition, role: &str) -> &'a str {
    match composition.member(role).map(|member| &member.source) {
        Some(Source::File(file)) => file,
        _ => unreachable!("the composition declares file role `{role}`"),
    }
}

/// Where this executable's release would be: the directory above its `bin`.
fn installed_generation() -> Result<PathBuf, String> {
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(executable.parent().and_then(Path::parent).ok_or("controller executable has no generation root")?.to_owned())
}

/// A developer's build has neither of a release's two records beside it. One of
/// them is enough: a release that lost the other is damaged, not absent.
fn named_tools_image(generation: &Path, tools: Result<GuestTools, String>) -> Result<Option<String>, String> {
    match tools {
        Ok(tools) => Ok(tools.tools_image),
        Err(_) if !generation.join("manifest.json").exists() && !generation.join(".generation.json").exists() => Ok(None),
        Err(reason) => Err(reason),
    }
}

/// The member whose file or tree contains `path`.
fn owner<'a>(composition: &'a Composition, path: &str) -> Option<&'a composition::Member> {
    composition.members.iter().find(|member| match &member.source {
        Source::File(file) => file == path,
        Source::Tree(tree) => Path::new(path).starts_with(tree) && path != tree,
    })
}

pub fn linux_amd64() -> Platform {
    Platform::new("linux", "amd64")
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../ci/fleet-candidates/fixtures/guest_tools.rs"));

    // Both admitted controller platforms resolve the same Linux guest cohort;
    // native controller bytes, missing members and mixed identities never satisfy it.
    // The finite generator covers both controllers and every named refusal boundary.
    #[hegel::test]
    fn controller_identity_cannot_replace_guest_build(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let controller = tc.draw(gs::integers::<usize>().min_value(0).max_value(1));
        let fault = tc.draw(gs::integers::<usize>().min_value(0).max_value(6));
        let temporary = tempfile::tempdir().expect("generation");
        let root = temporary.path();
        let files = write_guest_fixture(root);
        let mut manifest: serde_json::Value = serde_json::from_slice(&files["manifest.json"]).expect("manifest");
        manifest["platform"] = ["linux-x86_64-gnu2.36", "darwin-aarch64"][controller].into();
        fs::write(root.join("manifest.json"), serde_json::to_vec(&manifest).expect("manifest")).expect("manifest");
        let edit_files = |edit: &dyn Fn(&mut Vec<serde_json::Value>)| {
            let path = root.join(PREFIX).join("catalog.json");
            let mut catalog: serde_json::Value = serde_json::from_slice(&fs::read(&path).expect("catalog")).expect("catalog");
            edit(catalog["platforms"]["linux/amd64"]["files"].as_array_mut().expect("records"));
            fs::write(path, serde_json::to_vec(&catalog).expect("catalog")).expect("catalog mutation");
        };
        match fault {
            0 => {}
            1 => edit_files(&|files| files.retain(|file| file["path"] != "bin/drydock-agent")),
            2 => edit_files(&|files| files.retain(|file| file["path"] != "share/terminfo/x/xterm-ghostty")),
            3 => {
                manifest["sources"]["cleat"] = "0".repeat(40).into();
                fs::write(root.join("manifest.json"), serde_json::to_vec(&manifest).expect("manifest")).expect("manifest");
            }
            4 => fs::remove_file(root.join(PREFIX).join("catalog.json")).expect("old generation"),
            5 => {
                let mut outer: serde_json::Value = serde_json::from_slice(&files[".generation.json"]).expect("outer");
                outer["source_run"]["api_run_id"] = 43.into();
                fs::write(root.join(".generation.json"), serde_json::to_vec(&outer).expect("outer")).expect("outer");
            }
            // A member this release does not declare, though its catalog lists it.
            6 => edit_files(&|files| files.push(serde_json::json!({"path": "bin/extra", "sha256": "0".repeat(64)}))),
            _ => unreachable!(),
        }
        let controller = [linux_amd64(), Platform::new("darwin", "arm64")][controller].clone();
        let result = GuestTools::select(root, &controller, &linux_amd64());
        if fault == 0 {
            let tools = result.expect("matching guest build");
            assert_eq!(fs::read(tools.agent().path()).expect("agent"), files[&format!("{TREE}/bin/drydock-agent")]);
            // A release that built its own agent, as every one before #5465 did, names no image.
            assert_eq!(named_tools_image(root, Ok(tools.clone())), Ok(None));
            let mut catalog: serde_json::Value =
                serde_json::from_slice(&fs::read(root.join(PREFIX).join("catalog.json")).expect("catalog")).expect("catalog");
            catalog["tools_image"] = "registry.test/tools@sha256:1".into();
            fs::write(root.join(PREFIX).join("catalog.json"), serde_json::to_vec(&catalog).expect("catalog")).expect("catalog");
            let named = GuestTools::select(root, &controller, &linux_amd64());
            assert_eq!(named_tools_image(root, named), Ok(Some("registry.test/tools@sha256:1".into())));
            assert_eq!(fs::read(tools.file(composition::role::CLI)).expect("CLI"), files[&format!("{TREE}/bin/flotilla-vessel")]);
        } else {
            let reason = result.err().expect("invalid guest build must refuse");
            assert!(reason.contains("guest platform linux/amd64"));
            // Only a build outside a release may lack its tools image without a reason:
            // a damaged release gives one, even with one of its two records gone.
            let named = || named_tools_image(root, GuestTools::select(root, &controller, &linux_amd64()));
            assert_eq!(named(), Err(reason));
            let records = ["manifest.json", ".generation.json"];
            let first = tc.draw(gs::integers::<usize>().min_value(0).max_value(1));
            fs::remove_file(root.join(records[first])).expect("lose a record");
            assert!(named().is_err());
            fs::remove_file(root.join(records[1 - first])).expect("lose the other record");
            assert_eq!(named(), Ok(None));
        }
        assert!(GuestTools::resolve(root, &Platform::new("linux", "arm64")).err().expect("unsupported target").contains("NoPlatformBuild"));
    }

    // #3874 acceptance: a declared additional tool and companion tree validate
    // through the declaration alone; the shipped declaration refuses them, and
    // dropping a declared companion entry is refused by name.
    #[test]
    fn an_added_tool_and_companion_validate_through_the_declaration_alone() {
        let temporary = tempfile::tempdir().expect("generation");
        let root = temporary.path();
        write_guest_fixture(root);
        let mut catalog: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join(PREFIX).join("catalog.json")).expect("catalog")).expect("catalog");
        for (path, bytes) in [("bin/extra", &b"#!/bin/sh\n"[..]), ("share/extra/data/manifest", b"companion")] {
            fs::create_dir_all(root.join(TREE).join(path).parent().expect("parent")).expect("parent");
            fs::write(root.join(TREE).join(path), bytes).expect("extra file");
            catalog["platforms"]["linux/amd64"]["files"].as_array_mut().expect("records").push(serde_json::json!({
                "path": path, "sha256": format!("{:x}", Sha256::digest(bytes)), "size_bytes": bytes.len()
            }));
        }
        fs::write(root.join(PREFIX).join("catalog.json"), serde_json::to_vec(&catalog).expect("catalog")).expect("catalog");
        let mut extended = serde_json::to_value(composition::flotilla_tools()).expect("declaration");
        let members = extended["members"].as_array_mut().expect("members");
        members.push(serde_json::json!({"role": "extra", "file": "bin/extra", "install": "bin/extra"}));
        members.push(serde_json::json!({"role": "extra-data", "tree": "share/extra", "install": "share/extra", "requires": [{"path": "data/manifest"}]}));
        let extended: &'static Composition = Box::leak(Box::new(Composition::parse(&extended.to_string()).expect("extended declaration")));
        let tools = GuestTools::resolve_with(root, &linux_amd64(), extended).expect("extended build validates");
        assert_eq!(fs::read(tools.file("extra")).expect("extra"), b"#!/bin/sh\n");
        assert!(GuestTools::resolve(root, &linux_amd64()).err().expect("shipped declaration").contains("undeclared artifact bin/extra"));
        fs::remove_file(root.join(TREE).join("share/extra/data/manifest")).expect("drop companion");
        let mut catalog: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join(PREFIX).join("catalog.json")).expect("catalog")).expect("catalog");
        catalog["platforms"]["linux/amd64"]["files"]
            .as_array_mut()
            .expect("records")
            .retain(|record| record["path"] != "share/extra/data/manifest");
        fs::write(root.join(PREFIX).join("catalog.json"), serde_json::to_vec(&catalog).expect("catalog")).expect("catalog");
        let error = GuestTools::resolve_with(root, &linux_amd64(), extended).err().expect("missing companion");
        assert!(error.contains("missing extra-data artifact share/extra/data/manifest"), "{error}");
    }
}
