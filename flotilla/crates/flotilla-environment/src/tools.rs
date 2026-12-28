//! The tools a release brings its vessels, published on this host as versions: each a folder
//! under `tools` named by a checksum of what it holds, one of them named by `tools/current`.
//! Vessels here mount the published directories; others are sent the version `current` names.
//! Mount the stable directories, never a version's own, which would pin a vessel to it, nor
//! their parent, which would hide what the image keeps beside them. What a version holds, and
//! where, comes from its composition ([`crate::composition`]); nothing here names a tool.
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use crate::{composition::Composition, rust_build_limits};

/// One version of the tools: what it holds, and the name that says so.
#[derive(Clone)]
pub struct Version {
    name: String,
    /// The release's files, by where they are published.
    files: BTreeMap<PathBuf, PathBuf>,
    /// The real directories whose entries link into the current version.
    exposed: BTreeSet<PathBuf>,
}

impl Version {
    /// `files` are where each is published, where it is now, and its checksum as the release
    /// records it: nothing is read to name the version.
    pub fn new(composition: &Composition, files: impl IntoIterator<Item = (PathBuf, PathBuf, String)>) -> Self {
        let recorded = files.into_iter().map(|(path, source, sha256)| (path, (source, sha256))).collect::<BTreeMap<_, _>>();
        let mut name = Sha256::new();
        // The build limits count too: a vessel is sent them only with another version.
        let scripts = rust_build_limits::SCRIPTS.iter().flat_map(|(script, contents)| [script.as_bytes(), contents.as_bytes()]);
        for part in recorded.iter().flat_map(|(path, (_, sha256))| [path.as_os_str().as_encoded_bytes(), sha256.as_bytes()]).chain(scripts)
        {
            name.update((part.len() as u64).to_le_bytes());
            name.update(part);
        }
        Self {
            name: format!("{:x}", name.finalize()),
            files: recorded.into_iter().map(|(path, (source, _))| (path, source)).collect(),
            exposed: composition.exposed_directories(),
        }
    }

    /// The directories a vessel has of the published tools, relative to where they are published.
    pub fn directories(&self) -> impl Iterator<Item = &Path> {
        [Path::new("tools"), Path::new(rust_build_limits::DIRECTORY)].into_iter().chain(self.exposed.iter().map(PathBuf::as_path))
    }

    /// The stable entry points: what each exposed directory holds directly.
    fn entry_points(&self) -> BTreeSet<PathBuf> {
        let entry = |path: &PathBuf| {
            let exposed = path.ancestors().skip(1).find(|directory| self.exposed.contains(*directory))?;
            Some(exposed.join(path.strip_prefix(exposed).ok()?.components().next()?))
        };
        self.files.keys().filter_map(entry).collect()
    }

    /// Lay the version out in `directory`.
    fn write(&self, directory: &Path) -> io::Result<()> {
        for (path, source) in &self.files {
            let destination = directory.join(path);
            fs::create_dir_all(destination.parent().expect("a published path has a parent"))?;
            fs::copy(source, &destination).map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", source.display())))?;
        }
        Ok(())
    }
}

/// Write the build limits where vessels' variables name them. They lie beside the versions, not in
/// one: `current` may come to name a version of an older release, which would have none, and a
/// vessel's builds need them still.
fn write_build_limits(root: &Path) -> io::Result<()> {
    let directory = root.join(rust_build_limits::DIRECTORY);
    fs::create_dir_all(&directory)?;
    for (script, contents) in rust_build_limits::SCRIPTS {
        let destination = directory.join(script);
        if fs::read(&destination).is_ok_and(|held| held == contents.as_bytes()) {
            continue;
        }
        let staged = directory.join(".next");
        fs::write(&staged, contents)?;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))?;
        fs::rename(staged, destination)?;
    }
    Ok(())
}

/// How an entry point at `link` (relative to where the tools are published) names the current version.
fn current_from(link: &Path) -> PathBuf {
    let depth = link.parent().map_or(0, |parent| parent.components().count());
    std::iter::repeat_n("..", depth).collect::<PathBuf>().join("tools/current")
}

/// Publish `version` under `root` and make it current. A version already there is not read or
/// copied again. A filesystem lock serializes publishing and pruning across processes.
pub fn publish(root: &Path, version: &Version) -> io::Result<PathBuf> {
    let _lock = publication_lock(root)?;
    clear_staging(root)?;
    let tools = root.join("tools");
    let target = tools.join(&version.name);
    if !target.is_dir() {
        let staging = tools.join(".staging-next");
        version.write(&staging)?;
        fs::rename(&staging, &target)?;
    }
    write_build_limits(root)?;
    let links = version.entry_points();
    for path in &links {
        fs::create_dir_all(root.join(path).parent().expect("an entry point has a parent"))?;
        link(&root.join(path), &current_from(path).join(path))?;
    }
    link(&tools.join("current"), Path::new(&version.name))?;
    // Remove retired entry points only after current is published; active
    // readers still resolve old entries until the atomic generation flip. A
    // retired member's directory may no longer be exposed, so walk the root.
    remove_retired_links(root, Path::new(""), &links)?;
    Ok(target)
}

/// Remove every entry point into `tools/current` under `relative` that the
/// current declaration does not publish. Never follows links.
fn remove_retired_links(root: &Path, relative: &Path, current: &BTreeSet<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(root.join(relative))? {
        let entry = entry?;
        let path = relative.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() && path != Path::new("tools") {
            remove_retired_links(root, &path, current)?;
        } else if kind.is_symlink() && !current.contains(&path) && fs::read_link(entry.path())?.starts_with(current_from(&path)) {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

// Only call while holding the publication lock: no live publisher can own
// these intermediates, including after a daemon restart.
fn clear_staging(root: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(root.join("tools")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with(".staging-") && entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

fn publication_lock(root: &Path) -> io::Result<fs::File> {
    fs::create_dir_all(root)?;
    let file = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(root.join(".lock"))?;
    file.lock()?;
    Ok(file)
}

fn link(path: &Path, target: &Path) -> io::Result<()> {
    if fs::read_link(path).is_ok_and(|held| held == target) {
        return Ok(());
    }
    let temporary = path.with_file_name(format!(".link-{}", uuid::Uuid::new_v4()));
    std::os::unix::fs::symlink(target, &temporary)?;
    fs::rename(&temporary, path).inspect_err(|_| drop(fs::remove_file(&temporary)))
}

fn collect(source: &Path, relative: &Path, files: &mut Vec<(PathBuf, PathBuf)>) -> io::Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let name = relative.join(entry.file_name());
        if kind.is_dir() {
            collect(&entry.path(), &name, files)?;
        } else if kind.is_file() {
            files.push((name, entry.path()));
        } else {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "tools assets must be regular files"));
        }
    }
    Ok(())
}

/// Prune only generations proven unused by the provider. Failed or incomplete
/// observations must return false. In particular an old cleat retaining sessions
/// retains its executable and library generation. `current` is always protected.
pub fn prune(root: &Path, unused: impl FnMut(&Path) -> bool) -> io::Result<()> {
    let _lock = publication_lock(root)?;
    prune_locked(root, unused)
}

fn prune_locked(root: &Path, mut unused: impl FnMut(&Path) -> bool) -> io::Result<()> {
    clear_staging(root)?;
    let current = match fs::read_link(root.join("tools/current")) {
        Ok(current) => current,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in fs::read_dir(root.join("tools"))? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() || entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        if Path::new(&entry.file_name()) != current && unused(&entry.path()) {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

/// Local Docker shares the host PID namespace's kernel file identities even
/// when paths differ across mounts. Keep every generation with an executable,
/// mapped library, or open descriptor in a process of the provider's host UID.
/// Docker runs vessels with that UID; unrelated root/system processes must not
/// prevent collection by a non-root provider. Incomplete visibility
/// refuses pruning, preserving sessions rather than guessing from build SHAs.
#[cfg(target_os = "linux")]
pub fn prune_local(root: &Path) -> io::Result<()> {
    // Local Docker's host_user() runs vessel tools with this same real UID.
    // SAFETY: getuid is a side-effect-free process identity query.
    let owner = unsafe { libc::getuid() };
    prune_local_for(root, Path::new("/proc"), owner)
}

#[cfg(target_os = "linux")]
fn prune_local_for(root: &Path, processes: &Path, owner: u32) -> io::Result<()> {
    use std::{collections::HashSet, os::unix::fs::MetadataExt};
    // Observe and collect under the publication lock, so the protected current
    // generation cannot change between the process snapshot and deletion.
    let _lock = publication_lock(root)?;
    let mut used = HashSet::new();
    for entry in fs::read_dir(processes)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().parse::<u32>().is_err() {
            continue;
        }
        let process = entry.path();
        match fs::metadata(&process) {
            Ok(metadata) if metadata.uid() != owner => continue,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return Ok(()),
        }
        let inspect = (|| -> io::Result<()> {
            let metadata = fs::metadata(process.join("exe"))?;
            used.insert((metadata.dev(), metadata.ino()));
            let maps = fs::read_to_string(process.join("maps"))?;
            for line in maps.lines() {
                let fields: Vec<_> = line.split_whitespace().take(5).collect();
                if fields.len() != 5 {
                    return Err(io::Error::other("invalid process maps"));
                }
                let Some((major, minor)) = fields[3].split_once(':') else {
                    return Err(io::Error::other("invalid maps device"));
                };
                if let (Ok(major), Ok(minor), Ok(inode)) =
                    (u32::from_str_radix(major, 16), u32::from_str_radix(minor, 16), fields[4].parse::<u64>())
                {
                    used.insert((libc::makedev(major, minor), inode));
                } else {
                    return Err(io::Error::other("invalid maps identity"));
                }
            }
            for descriptor in fs::read_dir(process.join("fd"))? {
                match fs::metadata(descriptor?.path()) {
                    Ok(metadata) => {
                        used.insert((metadata.dev(), metadata.ino()));
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            Ok(())
        })();
        if inspect.is_err() {
            // Exited processes and kernel threads lack exe. If maps still has
            // content, inability to inspect it means a live unknown user.
            match fs::read_to_string(process.join("maps")) {
                Ok(maps) if maps.is_empty() => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                _ => return Ok(()),
            }
        }
    }
    prune_locked(root, |generation| {
        let mut files = Vec::new();
        if collect(generation, Path::new(""), &mut files).is_err() {
            return false;
        }
        files.iter().all(|(_, path)| fs::metadata(path).is_ok_and(|metadata| !used.contains(&(metadata.dev(), metadata.ino()))))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composition::Source;

    /// A release's files, laid out by the shipped declaration's generation paths.
    fn write_source(source: &Path, contents: &[u8]) {
        for file in [
            "bin/flotilla-vessel",
            "bin/flotilla-table",
            "bin/cleat",
            "lib/libghostty-vt.so.0",
            "share/terminfo/x/xterm-ghostty",
            "share/terminfo/LICENSE",
        ] {
            fs::create_dir_all(source.join(file).parent().unwrap()).unwrap();
            fs::write(source.join(file), contents).unwrap();
        }
    }

    /// The version `source` holds, as its catalog would record it.
    fn version_of(composition: &Composition, source: &Path) -> Version {
        let mut published = Vec::new();
        for (member, install) in composition.published() {
            let mut files = Vec::new();
            match &member.source {
                Source::File(file) => files.push((PathBuf::from(install), source.join(file))),
                Source::Tree(tree) => collect(&source.join(tree), Path::new(install), &mut files).unwrap(),
            }
            published.extend(files.into_iter().map(|(path, file)| {
                let sha256 = format!("{:x}", Sha256::digest(fs::read(&file).unwrap()));
                (path, file, sha256)
            }));
        }
        Version::new(composition, published)
    }
    fn version(source: &Path) -> Version {
        version_of(crate::composition::flotilla_tools(), source)
    }

    // A version already published is neither read nor copied, by any process: its source may be
    // gone. A lost entry point is still put back, and what an interrupted publish left is cleared.
    #[test]
    fn a_version_already_published_is_not_read_again() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("provider");
        let source = temp.path().join("source");
        write_source(&source, b"old");
        let old = version(&source);
        let first = publish(&root, &old).unwrap();
        fs::remove_dir_all(&source).unwrap();
        let abandoned = root.join("tools/.staging-interrupted");
        fs::create_dir_all(&abandoned).unwrap();
        fs::write(abandoned.join("partial"), b"interrupted").unwrap();
        fs::remove_file(root.join("bin/flotilla")).unwrap();
        assert_eq!(publish(&root, &old).unwrap(), first);
        assert!(!abandoned.exists());
        assert_eq!(fs::read(root.join("bin/flotilla")).unwrap(), b"old");
        write_source(&source, b"new");
        assert_ne!(publish(&root, &version(&source)).unwrap(), first);
        assert_eq!(fs::read(root.join("bin/flotilla")).unwrap(), b"new");
        // An older release's version has no build limits, and vessels keep them when it is current.
        fs::create_dir(root.join("tools/older")).unwrap();
        link(&root.join("tools/current"), Path::new("older")).unwrap();
        for (script, contents) in rust_build_limits::SCRIPTS {
            let script = root.join(rust_build_limits::DIRECTORY).join(script);
            assert_eq!(fs::read_to_string(&script).unwrap(), contents);
            assert_eq!(fs::metadata(script).unwrap().permissions().mode() & 0o777, 0o755);
        }
    }

    // #3874 acceptance: a tool and a companion tree added only to the
    // declaration are published through the same entry-point rules, and a
    // later declaration without them retires their entry points.
    #[test]
    fn declared_additions_publish_without_publisher_changes() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("provider");
        let source = temp.path().join("source");
        write_source(&source, b"tools");
        fs::create_dir_all(source.join("share/extra/data")).unwrap();
        fs::write(source.join("bin/extra"), b"extra").unwrap();
        fs::write(source.join("share/extra/data/manifest"), b"companion").unwrap();
        let mut extended = serde_json::to_value(crate::composition::flotilla_tools()).unwrap();
        let members = extended["members"].as_array_mut().unwrap();
        members.push(serde_json::json!({"role": "extra", "file": "bin/extra", "install": "bin/extra"}));
        members.push(serde_json::json!({"role": "extra-data", "tree": "share/extra", "install": "share/extra", "requires": [{"path": "data/manifest"}]}));
        let extended = Composition::parse(&extended.to_string()).unwrap();
        publish(&root, &version_of(&extended, &source)).unwrap();
        assert_eq!(fs::read_link(root.join("bin/extra")).unwrap(), Path::new("../tools/current/bin/extra"));
        assert_eq!(fs::read(root.join("bin/extra")).unwrap(), b"extra");
        assert_eq!(fs::read_link(root.join("share/extra/data")).unwrap(), Path::new("../../tools/current/share/extra/data"));
        assert_eq!(fs::read(root.join("share/extra/data/manifest")).unwrap(), b"companion");
        assert_eq!(fs::read(root.join("bin/flotilla")).unwrap(), b"tools");
        publish(&root, &version(&source)).unwrap();
        assert!(fs::symlink_metadata(root.join("bin/extra")).is_err(), "retired entry point removed");
        assert!(fs::symlink_metadata(root.join("share/extra/data")).is_err(), "retired companion removed");
        assert_eq!(fs::read(root.join("bin/cleat")).unwrap(), b"tools");
    }

    // A publish that fails part way leaves the current version selected and whole, and what it
    // copied is cleared by the next publish or prune.
    #[test]
    fn a_failed_publish_leaves_the_current_version() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("provider");
        prune(&root, |_| panic!("nothing was published")).unwrap();
        let source = temp.path().join("source");
        write_source(&source, b"initial");
        let current = publish(&root, &version(&source)).unwrap();
        write_source(&source, b"next");
        let next = version(&source);
        fs::remove_file(source.join("share/terminfo/x/xterm-ghostty")).unwrap();
        let error = publish(&root, &next).unwrap_err();
        assert!(error.to_string().contains("xterm-ghostty"), "{error}");
        assert_eq!(fs::read_link(root.join("tools/current")).unwrap(), Path::new(current.file_name().unwrap()));
        assert_eq!(fs::read(root.join("bin/cleat")).unwrap(), b"initial");
        prune(&root, |_| false).unwrap();
        assert_eq!(fs::read_dir(root.join("tools")).unwrap().count(), 2, "only current and its version remain");
        write_source(&source, b"next");
        publish(&root, &next).unwrap();
        assert_eq!(fs::read(root.join("bin/cleat")).unwrap(), b"next");
    }

    // Generated rolls span duplicate publications, changing bytes, active
    // leases and lease release. Every step preserves the current
    // complete generation and pruning conserves all leased generations.
    #[hegel::test]
    fn generated_rolls_preserve_current_and_leased_generations(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        write_source(&source, b"initial");
        let root = temp.path().join("provider");
        let mut current = publish(&root, &version(&source)).unwrap();
        let mut leases = vec![current.clone()];
        let length = tc.draw(gs::integers::<usize>().min_value(1).max_value(12));
        for index in 0..length {
            match tc.draw(gs::integers::<u8>().min_value(0).max_value(2)) {
                0 => assert_eq!(publish(&root, &version(&source)).unwrap(), current),
                1 => {
                    fs::write(source.join("bin/cleat"), format!("build-{index}")).unwrap();
                    current = publish(&root, &version(&source)).unwrap();
                    leases.push(current.clone());
                }
                _ => {
                    leases.retain(|lease| lease == &current);
                }
            }
            prune(&root, |generation| !leases.iter().any(|lease| lease == generation)).unwrap();
            assert!(leases.iter().all(|lease| lease.exists()));
            assert_eq!(fs::read_link(root.join("tools/current")).unwrap(), current.strip_prefix(root.join("tools")).unwrap());
            assert_eq!(fs::read(root.join("bin/cleat")).unwrap(), fs::read(source.join("bin/cleat")).unwrap());
            assert!(root.join("share/terminfo/x/xterm-ghostty").is_file());
        }
    }

    // Concurrent provisioning requests must converge on a complete reusable
    // generation, with no partial staging directories exposed as current.
    #[test]
    fn concurrent_publishers_reuse_one_complete_generation() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        write_source(&source, b"candidate");
        let root = temp.path().join("provider");
        let barrier = std::sync::Barrier::new(4);
        let generations = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        publish(&root, &version(&source)).unwrap()
                    })
                })
                .collect();
            threads.into_iter().map(|thread| thread.join().unwrap()).collect::<Vec<_>>()
        });
        assert!(generations.iter().all(|generation| generation == &generations[0]));
        assert_eq!(fs::read_dir(root.join("tools")).unwrap().count(), 2);
        assert_eq!(fs::read(root.join("bin/cleat")).unwrap(), b"candidate");
        assert_eq!(fs::read(root.join("share/terminfo/x/xterm-ghostty")).unwrap(), b"candidate");
    }

    // Process boundary: a synthetic /proc tree supplies kernel observations.
    // Real file identities protect an old generation even when mapped paths
    // differ; unknown owned processes defer collection, unrelated UIDs do not.
    #[cfg(target_os = "linux")]
    #[test]
    fn local_collection_tracks_file_identities_and_refuses_incomplete_owned_observations() {
        use std::os::unix::fs::MetadataExt;
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        write_source(&source, b"old");
        let root = temp.path().join("provider");
        let old = publish(&root, &version(&source)).unwrap();
        fs::write(source.join("bin/cleat"), b"new").unwrap();
        let new = publish(&root, &version(&source)).unwrap();
        let processes = temp.path().join("proc");
        let process = processes.join("123");
        fs::create_dir_all(process.join("fd")).unwrap();
        let owner = fs::metadata(&process).unwrap().uid();
        std::os::unix::fs::symlink(new.join("bin/cleat"), process.join("exe")).unwrap();
        let library = fs::metadata(old.join("lib/libghostty-vt.so.0")).unwrap();
        fs::write(
            process.join("maps"),
            format!(
                "0-1 r--p 0 {:x}:{:x} {} /different/container/path\n",
                libc::major(library.dev()),
                libc::minor(library.dev()),
                library.ino()
            ),
        )
        .unwrap();
        prune_local_for(&root, &processes, owner).unwrap();
        assert!(old.exists());
        fs::write(process.join("maps"), "").unwrap();
        std::os::unix::fs::symlink(old.join("bin/flotilla"), process.join("fd/9")).unwrap();
        prune_local_for(&root, &processes, owner).unwrap();
        assert!(old.exists());
        fs::remove_file(process.join("fd/9")).unwrap();
        fs::write(process.join("maps"), "invalid nonempty observation").unwrap();
        prune_local_for(&root, &processes, owner).unwrap();
        assert!(old.exists());
        prune_local_for(&root, &processes, owner.wrapping_add(1)).unwrap();
        assert!(!old.exists());
        assert!(new.exists());
    }
}
