//! Embed the stdlib image layer directories (ADR 0062) as release data. Every
//! subdirectory of `stdlib/image-layers/` becomes one entry holding each of its
//! files by relative path, with the executable bit where the platform reports
//! one. Files directly under `stdlib/image-layers/` (such as README.md) are not
//! layers and are skipped.
//!
//! A file naming `{source-repository:<package>}`, `{source-commit:<package>}` or
//! `{source-directory:<package>}` is embedded with where that package's source is fetched
//! from in their place, so a layer builds the same source the workspace links:
//! - a Git dependency (flotilla on its own): its repository and the commit `Cargo.lock`
//!   holds; the directory is empty, the repository's root;
//! - a package of this workspace (the monorepo tree, #4791): flotilla-org/flotilla at the
//!   tree commit `FLOTILLA_TREE_COMMIT` names, else at the last commit that touched the
//!   package, anything it compiles, or the lock, and the package's project directory
//!   (`fearnought/`). A build from a tree without its history (the Docker build, the fleet
//!   candidate build) names the commit it compiles in `FLOTILLA_TREE_COMMIT` (#4859). A builder
//!   that also names the package's project directory in `FLOTILLA_TREE_DIRECTORIES` (Buck,
//!   #4884) runs neither Cargo nor Git.
//!
//! In the tree, reading the commit from Git, the script also reruns whenever HEAD moves (a
//! commit, checkout, reset or ref-only update), so an incremental build never embeds a stale
//! commit (#4791, answer 6). On its own, flotilla's commit comes from the lock, which is already
//! watched, so HEAD is not.
#[path = "build/head_watch.rs"]
mod head_watch;
#[path = "build/tree_commit.rs"]
mod tree_commit;

use std::{
    collections::BTreeMap,
    ffi::OsString,
    fmt::Write as _,
    path::{Path, PathBuf},
    process::Command,
};

/// Where the monorepo tree lives (#4791).
const TREE_REPOSITORY: &str = "https://github.com/flotilla-org/flotilla";

fn main() {
    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR"));
    let root = manifest_dir.join("../../stdlib/image-layers");
    println!("cargo::rerun-if-changed={}", root.display());
    // The workspace's lock: flotilla's own, or the tree's root lock.
    let lock_path = manifest_dir
        .ancestors()
        .map(|directory| directory.join("Cargo.lock"))
        .find(|lock| lock.is_file())
        .unwrap_or_else(|| panic!("no Cargo.lock above {}", manifest_dir.display()));
    println!("cargo::rerun-if-changed={}", lock_path.display());
    println!("cargo::rerun-if-env-changed={}", tree_commit::TREE_COMMIT_VARIABLE);
    println!("cargo::rerun-if-env-changed={DIRECTORIES_VARIABLE}");
    let lock = std::fs::read_to_string(&lock_path).unwrap_or_else(|error| panic!("read {}: {error}", lock_path.display()));
    let mut sources = Sources { lock, root: lock_path.parent().expect("a lock has a directory").to_owned(), resolved: BTreeMap::new() };
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    // A missing root is a packaging error, not an empty stdlib: building on
    // regardless would ship a release whose startup sees no stdlib at all.
    assert!(root.is_dir(), "stdlib image layer root {} is missing", root.display());
    let mut layers = Vec::new();
    for entry in std::fs::read_dir(&root).unwrap_or_else(|error| panic!("read {}: {error}", root.display())) {
        let path = entry.unwrap_or_else(|error| panic!("read {}: {error}", root.display())).path();
        if path.is_dir() {
            layers.push(path);
        }
    }
    layers.sort();
    let canonical_root = root.canonicalize().unwrap_or_else(|error| panic!("canonicalize {}: {error}", root.display()));
    let mut generated = String::from("&[\n");
    for layer in layers {
        let name = layer.file_name().and_then(|name| name.to_str()).expect("layer directory names are UTF-8");
        let mut files = Vec::new();
        collect(&layer, &layer, &mut files);
        files.sort();
        writeln!(generated, "    EmbeddedLayerDirectory {{ directory: {name:?}, files: &[").expect("write to string");
        for (relative, path, executable) in files {
            let path = path.canonicalize().unwrap_or_else(|error| panic!("canonicalize {}: {error}", path.display()));
            let path = with_sources(&path, &mut sources, &out_dir.join("stdlib-image-layers").join(name).join(&relative));
            let include = include(&path, &canonical_root, &out_dir);
            writeln!(generated, "        ({relative:?}, {include}, {executable}),").expect("write to string");
        }
        generated.push_str("    ] },\n");
    }
    generated.push(']');
    let out = out_dir.join("stdlib_image_layers.rs");
    std::fs::write(&out, generated).unwrap_or_else(|error| panic!("write {}: {error}", out.display()));
}

/// The generated expression embedding `path`, a file under the layer root or a filled copy under
/// `OUT_DIR`, named through `CARGO_MANIFEST_DIR` or `OUT_DIR` rather than by its absolute path:
/// the generated file is source the crate compiles, so a path in it would make this crate, and
/// every crate above it, differ between checkouts in different directories.
fn include(path: &Path, root: &Path, out_dir: &Path) -> String {
    let (variable, base, relative) = if let Ok(relative) = path.strip_prefix(out_dir) {
        ("OUT_DIR", "/", relative)
    } else if let Ok(relative) = path.strip_prefix(root) {
        ("CARGO_MANIFEST_DIR", "/../../stdlib/image-layers/", relative)
    } else {
        panic!("{} is neither under {} nor under {}", path.display(), root.display(), out_dir.display());
    };
    let relative = relative.to_str().unwrap_or_else(|| panic!("{} is not UTF-8", relative.display())).replace('\\', "/");
    format!("include_bytes!(concat!(env!({variable:?}), {:?}))", format!("{base}{relative}"))
}

/// `path` itself, or, when it names a `{source-…:<package>}` token, a copy at `copy` with each
/// token replaced by where that package's source is fetched from.
fn with_sources(path: &Path, sources: &mut Sources, copy: &Path) -> PathBuf {
    const OPEN: &str = "{source-";
    let Ok(text) = std::fs::read_to_string(path) else { return path.to_path_buf() };
    if !text.contains(OPEN) {
        return path.to_path_buf();
    }
    let mut filled = String::new();
    let mut rest = text.as_str();
    while let Some(start) = rest.find(OPEN) {
        let (before, token) = rest.split_at(start);
        let end = token.find('}').unwrap_or_else(|| panic!("{}: unterminated {OPEN}", path.display()));
        let (part, package) =
            token[OPEN.len()..end].split_once(':').unwrap_or_else(|| panic!("{}: {OPEN}…}} names no package", path.display()));
        let source = sources.source(package).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        filled.push_str(before);
        filled.push_str(match part {
            "repository" => &source.repository,
            "commit" => &source.commit,
            "directory" => &source.directory,
            other => panic!("{}: unknown token {OPEN}{other}:{package}}}", path.display()),
        });
        rest = &token[end + 1..];
    }
    filled.push_str(rest);
    std::fs::create_dir_all(copy.parent().expect("a copy has a parent"))
        .unwrap_or_else(|error| panic!("create {}: {error}", copy.display()));
    std::fs::write(copy, filled).unwrap_or_else(|error| panic!("write {}: {error}", copy.display()));
    copy.to_path_buf()
}

#[derive(Clone)]
struct Source {
    repository: String,
    commit: String,
    /// The package's project directory within `repository`, with a trailing `/`; empty for its root.
    directory: String,
}

struct Sources {
    lock: String,
    /// The workspace root: the lock's directory.
    root: PathBuf,
    resolved: BTreeMap<String, Source>,
}

impl Sources {
    fn source(&mut self, package: &str) -> Result<Source, String> {
        if let Some(source) = self.resolved.get(package) {
            return Ok(source.clone());
        }
        let source = match locked_git_source(&self.lock, package) {
            Some((repository, commit)) => Source { repository, commit, directory: String::new() },
            None => self.tree_source(package)?,
        };
        self.resolved.insert(package.to_owned(), source.clone());
        Ok(source)
    }

    /// A package of this workspace: the tree's repository at the last commit touching the package,
    /// the in-tree packages it compiles for this target, or the lock.
    fn tree_source(&self, package: &str) -> Result<Source, String> {
        let given = std::env::var(tree_commit::TREE_COMMIT_VARIABLE).ok();
        // A builder that names the tree commit and the package's project directory (Buck, #4884)
        // needs neither Cargo nor Git.
        if let Some(directory) = given_directory(package) {
            let commit = tree_commit::tree_commit(package, given.as_deref(), || {
                Err(format!("{DIRECTORIES_VARIABLE} names package `{package}`, so its builder names the commit too"))
            })?;
            return Ok(Source { repository: TREE_REPOSITORY.to_owned(), commit, directory });
        }
        let target = std::env::var("TARGET").map_err(|error| format!("Cargo sets TARGET: {error}"))?;
        let args = [
            "tree",
            "--locked",
            "--edges",
            "normal,build",
            "--prefix",
            "none",
            "--format",
            "{p}",
            "--target",
            &target,
            "--package",
            package,
        ];
        let tree = run(&self.root, cargo(), &args)
            .map_err(|error| format!("package `{package}` is neither a Git dependency in Cargo.lock nor in this workspace: {error}"))?;
        let mut paths = vec!["Cargo.lock".to_owned()];
        let mut directory = None;
        for line in tree.lines() {
            let line = line.trim().trim_end_matches(" (*)");
            let Some(path) = line.rsplit_once(" (").and_then(|(_, source)| source.strip_suffix(')')).map(Path::new) else { continue };
            let Ok(relative) = path.strip_prefix(&self.root) else { continue };
            println!("cargo::rerun-if-changed={}", path.display());
            let relative = relative.to_str().ok_or("non-UTF-8 package path")?.replace('\\', "/");
            // The first line is the package itself: its project is its top-level directory.
            directory.get_or_insert_with(|| relative.split('/').next().filter(|first| !first.is_empty()).map(|first| format!("{first}/")));
            paths.push(if relative.is_empty() { ".".to_owned() } else { relative });
        }
        let directory = directory.ok_or_else(|| format!("package `{package}` is not in this workspace"))?.unwrap_or_default();
        let commit = tree_commit::tree_commit(package, given.as_deref(), || {
            // The commit read here moves with HEAD: rerun when HEAD moves, not only when these paths change.
            let git = |args: &[&str]| {
                run(&self.root, "git".into(), args).ok().map(|output| output.trim().to_owned()).filter(|output| !output.is_empty())
            };
            for path in head_watch::head_watch_paths(&self.root, git) {
                println!("cargo::rerun-if-changed={}", path.display());
            }
            paths.sort();
            paths.dedup();
            let mut log = vec!["log", "-1", "--format=%H", "--"];
            log.extend(paths.iter().map(String::as_str));
            run(&self.root, "git".into(), &log)
        })?;
        Ok(Source { repository: TREE_REPOSITORY.to_owned(), commit, directory })
    }
}

/// Names each workspace package's project directory, as `<package>=<directory>/` pairs separated
/// by commas, for a builder that runs this script without Cargo (Buck, #4884).
const DIRECTORIES_VARIABLE: &str = "FLOTILLA_TREE_DIRECTORIES";

/// `package`'s project directory, with its trailing `/`, as `FLOTILLA_TREE_DIRECTORIES` names it.
fn given_directory(package: &str) -> Option<String> {
    let directories = std::env::var(DIRECTORIES_VARIABLE).ok()?;
    directories
        .split(',')
        .find_map(|pair| pair.split_once('=').filter(|(name, _)| *name == package).map(|(_, directory)| directory.to_owned()))
}

/// The repository and commit of `package`'s Git source in `lock`: `git+<repository>[?query]#<commit>`.
fn locked_git_source(lock: &str, package: &str) -> Option<(String, String)> {
    let mut sources = lock.split("[[package]]").filter_map(|entry| {
        let field = |key: &str| {
            entry.lines().find_map(|line| line.strip_prefix(key)?.trim().strip_prefix('=')?.trim().strip_prefix('"')?.strip_suffix('"'))
        };
        (field("name ")? == package).then(|| field("source "))?.and_then(|source| {
            let (repository, commit) = source.strip_prefix("git+")?.rsplit_once('#')?;
            Some((repository.split_once('?').map_or(repository, |(repository, _)| repository).to_owned(), commit.to_owned()))
        })
    });
    let source = sources.next()?;
    sources.all(|other| other == source).then_some(source)
}

fn cargo() -> OsString {
    std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into())
}

fn run(directory: &Path, program: OsString, args: &[&str]) -> Result<String, String> {
    let output = Command::new(&program)
        .current_dir(directory)
        .args(args)
        .output()
        .map_err(|error| format!("cannot run {} {}: {error}", program.to_string_lossy(), args.join(" ")))?;
    if !output.status.success() {
        return Err(format!("{} {} failed: {}", program.to_string_lossy(), args.join(" "), String::from_utf8_lossy(&output.stderr)));
    }
    String::from_utf8(output.stdout).map_err(|error| format!("{} printed non-UTF-8: {error}", program.to_string_lossy()))
}

fn collect(root: &Path, directory: &Path, files: &mut Vec<(String, PathBuf, bool)>) {
    for entry in std::fs::read_dir(directory).unwrap_or_else(|error| panic!("read {}: {error}", directory.display())) {
        let path = entry.unwrap_or_else(|error| panic!("read {}: {error}", directory.display())).path();
        if path.is_dir() {
            collect(root, &path, files);
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .expect("collected paths are below the layer directory")
            .components()
            .map(|component| component.as_os_str().to_str().expect("layer file names are UTF-8"))
            .collect::<Vec<_>>()
            .join("/");
        files.push((relative, path.clone(), executable(&path)));
    }
}

#[cfg(unix)]
fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|metadata| metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn executable(_path: &Path) -> bool {
    false
}
