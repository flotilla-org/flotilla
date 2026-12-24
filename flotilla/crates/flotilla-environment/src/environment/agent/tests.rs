use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

// Scenario: a reconcile reuses the digest without reading unchanged binaries;
// replacing a file with equal-length content invalidates that cache.
#[test]
fn layer_identity_cache_skips_reads_and_detects_atomic_replacement() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("cli");
    std::fs::write(&source, b"old").unwrap();
    let entries = vec![(source.clone(), PathBuf::from("/opt/flotilla/cli"), 0o755)];
    let reads = AtomicUsize::new(0);
    let read = |path: &Path| {
        reads.fetch_add(1, Ordering::SeqCst);
        std::fs::read(path)
    };
    let first = snapshot_layer(entries.clone(), vec![], None, read).unwrap().unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert!(snapshot_layer(entries.clone(), vec![], Some(&first.sources), read).unwrap().is_none());
    assert_eq!(reads.load(Ordering::SeqCst), 1, "unchanged layers never read binary bytes");
    let replacement = directory.path().join("replacement");
    std::fs::write(&replacement, b"new").unwrap();
    std::fs::rename(replacement, &source).unwrap();
    let changed = snapshot_layer(entries, vec![], Some(&first.sources), read).unwrap().unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    assert_eq!(changed.files[Path::new("/opt/flotilla/cli")], b"new");
    assert_ne!(changed.sources, first.sources);
}

/// A layer's files, by name, and the generation its `current` link selects.
#[derive(Clone, Debug)]
struct Generation {
    files: BTreeMap<String, Vec<u8>>,
    current: String,
}

impl Generation {
    fn draw(tc: &hegel::TestCase) -> Self {
        use hegel::generators as gs;
        let names = gs::sampled_from(vec!["cli".to_string(), "cleat".to_string(), "lib".to_string()]);
        let bytes = gs::sampled_from(vec![b"old".to_vec(), b"new".to_vec()]);
        let files = tc.draw(gs::vecs(gs::tuples!(names, bytes)).min_size(1).max_size(3)).into_iter().collect();
        Self { files, current: tc.draw(gs::sampled_from(vec!["1".repeat(64), "2".repeat(64)])) }
    }
    /// The tool that installs it below `vessel`, its files laid out afresh below `host`.
    fn tool(&self, host: &Path, vessel: &Path) -> EnvironmentTool {
        use crate::environment::{EnvironmentToolAssetAccess::ReadOnly, EnvironmentToolAssetKind::Directory};
        let _ = std::fs::remove_dir_all(host);
        std::fs::create_dir_all(host.join("bin")).unwrap();
        std::fs::create_dir_all(host.join("tools")).unwrap();
        for (name, bytes) in &self.files {
            std::fs::write(host.join("bin").join(name), bytes).unwrap();
        }
        std::fs::create_dir_all(host.join("tools").join(&self.current)).unwrap();
        std::fs::write(host.join("tools").join(&self.current).join("cli"), &self.current).unwrap();
        std::os::unix::fs::symlink(&self.current, host.join("tools/current")).unwrap();
        ["bin", "tools"].into_iter().fold(EnvironmentTool::new("tools", vessel.join("bin/cli")), |tool, directory| {
            tool.with_asset(EnvironmentToolAsset::new(host.join(directory), vessel.join(directory), Directory, ReadOnly, "tools"))
        })
    }
    fn installed(&self, vessel: &Path) -> bool {
        self.files.iter().all(|(name, bytes)| std::fs::read(vessel.join("bin").join(name)).is_ok_and(|held| held == *bytes))
            && std::fs::read_link(vessel.join("tools/current")).is_ok_and(|held| held == Path::new(&self.current))
    }
}

/// The inode of each file and directory below `vessel`: a file sent again has a new one.
fn inodes(vessel: &Path) -> BTreeMap<PathBuf, u64> {
    use std::os::unix::fs::MetadataExt;
    let entries = ["bin", "tools"].into_iter().flat_map(|directory| std::fs::read_dir(vessel.join(directory)).unwrap());
    let held = entries.map(|entry| entry.unwrap().path()).map(|path| (std::fs::symlink_metadata(&path).unwrap(), path));
    held.filter(|(metadata, _)| !metadata.is_symlink()).map(|(metadata, path)| (path, metadata.ino())).collect()
}

// Whatever layers a vessel was given before, through this handle or an earlier daemon's, whichever
// of those pushes broke off part way, and whichever generation a daemon that keeps no record
// selected in between, a push that succeeds leaves the vessel with its whole layer; and a daemon
// that restarts and pushes that layer again sends no file.
#[hegel::test]
fn a_push_brings_any_vessel_to_its_layer_and_repeats_nothing(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let directory = tempfile::tempdir().unwrap();
    let (host, vessel) = (directory.path().join("host"), directory.path().join("vessel"));
    let agent = memory::MemoryAgent::new();
    let handle = || AgentRunner::without_attach_forwards(agent.clone());
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let mut runner = handle();
        // Few layers, each pushed often: an interrupted push shows once an earlier layer returns.
        let layers = [Generation::draw(&tc), Generation::draw(&tc)];
        for _ in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(10)) {
            if tc.draw(gs::booleans()) {
                runner = handle();
                let current = vessel.join("tools/current");
                if tc.draw(gs::booleans()) && std::fs::remove_file(&current).is_ok() {
                    std::os::unix::fs::symlink("0".repeat(64), &current).unwrap();
                }
            }
            let generation = &layers[tc.draw(gs::integers::<usize>().max_value(1))];
            let tool = generation.tool(&host, &vessel);
            let blocked = tc.draw(gs::booleans()).then(|| vessel.join("bin").join(generation.files.keys().next_back().unwrap()));
            // A directory in a file's place refuses that file, after those before it were sent. The
            // vessel's own file, set aside meanwhile, is back before the next push.
            let aside = directory.path().join("aside");
            if let Some(blocked) = &blocked {
                let _ = std::fs::rename(blocked, &aside);
                std::fs::create_dir_all(blocked.join("occupied")).unwrap();
            }
            let pushed = runner.push_tools(std::slice::from_ref(&tool)).await;
            if let Some(blocked) = &blocked {
                std::fs::remove_dir_all(blocked).unwrap();
                let _ = std::fs::rename(&aside, blocked);
            }
            if blocked.is_none() {
                pushed.unwrap();
                assert!(generation.installed(&vessel), "{generation:?}");
                let before = inodes(&vessel);
                handle().push_tools(std::slice::from_ref(&generation.tool(&host, &vessel))).await.unwrap();
                assert_eq!(inodes(&vessel), before, "a restarted daemon sends an unchanged layer again");
            }
        }
    });
}
