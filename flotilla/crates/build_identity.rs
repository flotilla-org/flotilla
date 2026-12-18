use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const FNV_OFFSET_BASIS: u64 = 0xcbf29ce484222325;
const FNV_PRIME: u64 = 0x100000001b3;

// Generate diagnostic identity only for the final binaries. Libraries receive
// it through flotilla_daemon_api::build_info at startup, so workspace edits do not
// invalidate unrelated library crates.
// Protocol compatibility remains governed by the separate protocol fingerprint.

fn git_output(workspace_root: &Path, args: &[&str]) -> Option<String> {
    Command::new("git")
        .current_dir(workspace_root)
        .args(args)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|output| output.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn collect_files(path: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    if path.is_file() {
        files.push(path.to_owned());
        return Ok(());
    }

    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, files)?;
        } else {
            files.push(path);
        }
    }
    Ok(())
}

fn hash_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

// Canonicalize before sorting too: native separator ordering can differ.
fn canonical_path(path: &str) -> String {
    path.replace('\\', "/")
}

fn canonical_files<T>(files: impl IntoIterator<Item = (String, T)>) -> Vec<(String, T)> {
    let mut files: Vec<_> = files.into_iter().map(|(name, value)| (canonical_path(&name), value)).collect();
    files.sort_by(|left, right| left.0.cmp(&right.0));
    files
}

fn hash_file(mut hash: u64, path: &str, contents: &[u8]) -> u64 {
    hash = hash_bytes(hash, canonical_path(path).as_bytes());
    hash = hash_bytes(hash, &[0]);
    // Preserve lone CR bytes and arbitrary binary bytes; only CRLF is normalized.
    for (index, byte) in contents.iter().enumerate() {
        if *byte != b'\r' || contents.get(index + 1) != Some(&b'\n') {
            hash = hash_bytes(hash, &[*byte]);
        }
    }
    hash_bytes(hash, &[0xff])
}

// The binaries that share one build id: `flotilla` and the sibling binaries it hands off to.
const BINARIES: &[&str] = &["flotilla", "flotilla-tui", "flotilla-table"];

fn cargo(directory: &Path, args: &[&str]) -> Result<String, String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(&cargo)
        .current_dir(directory)
        .args(args)
        .output()
        .map_err(|error| format!("cannot run cargo {}: {error}", args.join(" ")))?;
    if !output.status.success() {
        return Err(format!("cargo {} failed: {}", args.join(" "), String::from_utf8_lossy(&output.stderr)));
    }
    String::from_utf8(output.stdout).map_err(|error| format!("cargo {} printed non-UTF-8: {error}", args.join(" ")))
}

// The workspace root holds Cargo.lock: this repository's root on its own, the tree's root in the monorepo.
fn cargo_workspace_root(manifest_dir: &Path) -> Result<PathBuf, String> {
    let manifest = cargo(manifest_dir, &["locate-project", "--workspace", "--message-format", "plain"])?;
    Path::new(manifest.trim()).parent().map(Path::to_owned).ok_or_else(|| format!("no workspace root above {manifest}"))
}

// The workspace packages compiled into the binaries for this target, from Cargo's own graph:
// the build id covers the paths the binaries depend on, not the whole workspace (#4791).
fn package_directories(workspace_root: &Path) -> Result<Vec<PathBuf>, String> {
    let target = std::env::var("TARGET").map_err(|error| format!("Cargo sets TARGET: {error}"))?;
    let mut args = vec!["tree", "--locked", "--edges", "normal,build", "--prefix", "none", "--format", "{p}", "--target", &target];
    for binary in BINARIES {
        args.extend(["--package", binary]);
    }
    Ok(workspace_package_directories(&cargo(workspace_root, &args)?, workspace_root))
}

// `cargo tree --format {p}` lines name a path package as `name vX (/its/directory)`, after any
// `(proc-macro)` marker and before a repeat's ` (*)`; registry and Git packages carry no path.
fn workspace_package_directories(tree: &str, workspace_root: &Path) -> Vec<PathBuf> {
    let mut directories: Vec<PathBuf> = tree
        .lines()
        .filter_map(|line| {
            let line = line.trim().trim_end_matches(" (*)");
            let (_, source) = line.rsplit_once(" (")?;
            let path = Path::new(source.strip_suffix(')')?);
            (path.is_absolute() && path.starts_with(workspace_root)).then(|| path.to_owned())
        })
        .collect();
    directories.sort();
    directories.dedup();
    directories
}

fn source_fingerprint(workspace_root: &Path, directories: &[PathBuf], identity_dir: &Path) -> Result<String, String> {
    // Deliberately fingerprint every package the binaries compile rather than a
    // hand-maintained subset: dirty inputs must change diagnostics, while only the
    // final executables are invalidated by this fingerprint.
    let mut inputs = vec![
        workspace_root.join("Cargo.lock"),
        workspace_root.join("Cargo.toml"),
        identity_dir.join("assets"),
        identity_dir.join("crates").join("build_identity.rs"),
    ];
    for directory in directories {
        inputs.extend([directory.join("Cargo.toml"), directory.join("build.rs"), directory.join("src")]);
    }
    inputs.retain(|input| input.exists());
    let mut files = Vec::new();
    for input in &inputs {
        println!("cargo::rerun-if-changed={}", input.display());
        collect_files(input, &mut files).map_err(|error| format!("cannot collect {}: {error}", input.display()))?;
    }
    let files: Vec<_> = files
        .into_iter()
        .map(|path| {
            let relative = path.strip_prefix(workspace_root).unwrap_or(&path);
            let name = relative.to_str().ok_or_else(|| format!("non-UTF-8 source path: {}", relative.display()))?;
            Ok((name.to_owned(), path))
        })
        .collect::<Result<_, String>>()?;

    let mut hash = FNV_OFFSET_BASIS;
    for (relative, path) in canonical_files(files) {
        let contents = fs::read(&path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        hash = hash_file(hash, &relative, &contents);
    }
    Ok(format!("{hash:016x}"))
}

// The last commit that touched any of the binaries' packages, the lock or the workspace manifest.
fn scoped_revision(workspace_root: &Path, directories: &[PathBuf]) -> Option<String> {
    let mut args = vec![
        "log".to_owned(),
        "-1".to_owned(),
        "--format=%H".to_owned(),
        "--".to_owned(),
        "Cargo.lock".to_owned(),
        "Cargo.toml".to_owned(),
    ];
    for directory in directories {
        let relative = directory.strip_prefix(workspace_root).ok()?;
        args.push(if relative.as_os_str().is_empty() { ".".to_owned() } else { relative.to_str()?.replace('\\', "/") });
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    git_output(workspace_root, &args).map(|revision| revision.chars().take(12).collect())
}

/// The build id a builder names instead of this script reading Cargo and Git:
/// `FLOTILLA_BUILD_ID_STAMP`, or the contents of the file `FLOTILLA_BUILD_ID_FILE` names (Buck's
/// digest of the binaries' sources, #4884). The variable wins over the file. Not
/// `FLOTILLA_BUILD_ID` itself: Cargo hands the value this script emits to the tests it runs,
/// and a nested build in a test must not take the outer build's id.
fn given_build_id() -> Option<String> {
    if let Some(id) = std::env::var("FLOTILLA_BUILD_ID_STAMP").ok().filter(|value| !value.is_empty()) {
        return Some(id);
    }
    let path = std::env::var_os("FLOTILLA_BUILD_ID_FILE").filter(|value| !value.is_empty())?;
    println!("cargo::rerun-if-changed={}", Path::new(&path).display());
    let id = fs::read_to_string(&path).unwrap_or_else(|error| panic!("cannot read FLOTILLA_BUILD_ID_FILE {}: {error}", Path::new(&path).display()));
    Some(id.trim().to_owned()).filter(|id| !id.is_empty())
}

pub(crate) fn main() {
    println!("cargo::rerun-if-env-changed=FLOTILLA_BUILD_ID_STAMP");
    println!("cargo::rerun-if-env-changed=FLOTILLA_BUILD_ID_FILE");

    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR"));
    let build_id = given_build_id().unwrap_or_else(|| {
        // The root package, or a sibling binary's crate under `crates/` (#4249): each fingerprints the
        // packages all three binaries compile, so `flotilla` and its siblings built together share one id.
        let project_root =
            manifest_dir.ancestors().find(|dir| dir.join("crates").join("build_identity.rs").is_file()).unwrap_or(manifest_dir.as_path());
        // `--git-path` answers relative to `project_root`, and Cargo reads a relative watched path
        // against the package: a sibling binary's crate watched a `.git/HEAD` that does not exist,
        // which Cargo treats as always changed, so it rebuilt on every Cargo invocation.
        if let Some(head) = git_output(project_root, &["rev-parse", "--git-path", "HEAD"]) {
            println!("cargo::rerun-if-changed={}", project_root.join(head).display());
        }
        if let Some(reference) = git_output(project_root, &["symbolic-ref", "-q", "HEAD"]) {
            if let Some(reference_path) = git_output(project_root, &["rev-parse", "--git-path", &reference]) {
                println!("cargo::rerun-if-changed={}", project_root.join(reference_path).display());
            }
        }
        let tree_root = cargo_workspace_root(&manifest_dir).unwrap_or_else(|error| panic!("cannot find the workspace root: {error}"));
        let directories = package_directories(&tree_root).unwrap_or_else(|error| panic!("cannot list the binaries' packages: {error}"));
        let revision = scoped_revision(&tree_root, &directories).unwrap_or_else(|| "unknown".to_string());
        let fingerprint = source_fingerprint(&tree_root, &directories, project_root)
            .unwrap_or_else(|error| panic!("cannot fingerprint executable sources: {error}"));
        format!("{revision}+{fingerprint}")
    });
    println!("cargo::rustc-env=FLOTILLA_BUILD_ID={build_id}");
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour: identical source trees have identical fingerprints across path
    // separators and checkout line endings, including empty and binary contents.
    #[test]
    fn only_path_packages_beneath_the_workspace_root_are_covered() {
        // Finite table of `cargo tree --format {p}` shapes: a path package once and repeated, a
        // proc-macro path package, the root package, registry and Git packages, and a path
        // package outside the workspace. Each directory appears once, sorted.
        let root = Path::new("/tree");
        let tree = "flotilla v0.1.0 (/tree/flotilla)\n\
                    flotilla-core v0.1.0 (/tree/flotilla/crates/flotilla-core)\n\
                    rigging-tls v0.1.0 (/tree/rigging/crates/rigging-tls)\n\
                    flotilla-core v0.1.0 (/tree/flotilla/crates/flotilla-core) (*)\n\
                    flotilla-schema-derive v0.1.0 (proc-macro) (/tree/flotilla/crates/flotilla-schema-derive)\n\
                    serde v1.0.230\n\
                    serde_derive v1.0.230 (proc-macro)\n\
                    drydock v0.1.0 (https://github.com/flotilla-org/drydock?branch=main#8cc6730f)\n\
                    elsewhere v0.1.0 (/other/elsewhere)\n";
        assert_eq!(
            workspace_package_directories(tree, root),
            [
                "/tree/flotilla",
                "/tree/flotilla/crates/flotilla-core",
                "/tree/flotilla/crates/flotilla-schema-derive",
                "/tree/rigging/crates/rigging-tls"
            ]
            .map(PathBuf::from)
        );
    }

    #[test]
    fn checkout_platform_does_not_change_fingerprint() {
        let contents: &[&[u8]] = &[b"", b"\n", b"a\nb\n", b"a\nb", b"\r", b"\r\r", b"\xff\0\n"];
        for content in contents {
            let crlf: Vec<_> = content.iter().flat_map(|byte| if *byte == b'\n' { vec![b'\r', b'\n'] } else { vec![*byte] }).collect();
            let unix = [("src/a0.rs", *content), ("src/a/b.rs", b"other\n".as_slice())];
            let windows = [("src\\a0.rs", crlf.as_slice()), ("src\\a\\b.rs", b"other\r\n".as_slice())];
            let fingerprint = |files: &[(&str, &[u8])]| {
                let files = canonical_files(files.iter().map(|(name, bytes)| ((*name).to_owned(), *bytes)));
                files.iter().fold(FNV_OFFSET_BASIS, |hash, (path, bytes)| hash_file(hash, path, bytes))
            };
            assert_eq!(fingerprint(&unix), fingerprint(&windows));
        }
    }

    // Behaviour: meaningful changes still distinguish dirty source trees.
    #[test]
    fn source_changes_remain_distinct() {
        let original = hash_file(FNV_OFFSET_BASIS, "src/a.rs", b"a\n");
        assert_ne!(original, hash_file(FNV_OFFSET_BASIS, "src/b.rs", b"a\n"));
        assert_ne!(original, hash_file(FNV_OFFSET_BASIS, "src/a.rs", b"b\n"));
        assert_ne!(hash_file(FNV_OFFSET_BASIS, "a", b"\r"), hash_file(FNV_OFFSET_BASIS, "a", b""));
    }
}
