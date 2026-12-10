//! Embed the stdlib image layer directories (ADR 0062) as release data. Every
//! subdirectory of `stdlib/image-layers/` becomes one entry holding each of its
//! files by relative path, with the executable bit where the platform reports
//! one. Files directly under `stdlib/image-layers/` (such as README.md) are not
//! layers and are skipped. A file naming `{cargo-lock:<package>}` is embedded with
//! the commit the workspace's `Cargo.lock` holds for that Git package in its place,
//! so a layer builds the same source the workspace links.
use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
};

fn main() {
    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR"));
    let root = manifest_dir.join("../../stdlib/image-layers");
    println!("cargo::rerun-if-changed={}", root.display());
    let lock_path = manifest_dir.join("../../Cargo.lock");
    println!("cargo::rerun-if-changed={}", lock_path.display());
    let lock = std::fs::read_to_string(&lock_path).unwrap_or_else(|error| panic!("read {}: {error}", lock_path.display()));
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
    let mut generated = String::from("&[\n");
    for layer in layers {
        let name = layer.file_name().and_then(|name| name.to_str()).expect("layer directory names are UTF-8");
        let mut files = Vec::new();
        collect(&layer, &layer, &mut files);
        files.sort();
        writeln!(generated, "    EmbeddedLayerDirectory {{ directory: {name:?}, files: &[").expect("write to string");
        for (relative, path, executable) in files {
            let path = path.canonicalize().unwrap_or_else(|error| panic!("canonicalize {}: {error}", path.display()));
            let path = with_locked_commits(&path, &lock, &out_dir.join("stdlib-image-layers").join(name).join(&relative));
            writeln!(generated, "        ({relative:?}, include_bytes!({:?}), {executable}),", path.display().to_string())
                .expect("write to string");
        }
        generated.push_str("    ] },\n");
    }
    generated.push(']');
    let out = out_dir.join("stdlib_image_layers.rs");
    std::fs::write(&out, generated).unwrap_or_else(|error| panic!("write {}: {error}", out.display()));
}

/// `path` itself, or, when it names `{cargo-lock:<package>}`, a copy at `copy` with each such
/// token replaced by the commit `lock` holds for that Git package.
fn with_locked_commits(path: &Path, lock: &str, copy: &Path) -> PathBuf {
    const OPEN: &str = "{cargo-lock:";
    let Ok(text) = std::fs::read_to_string(path) else { return path.to_path_buf() };
    if !text.contains(OPEN) {
        return path.to_path_buf();
    }
    let mut filled = String::new();
    let mut rest = text.as_str();
    while let Some(start) = rest.find(OPEN) {
        let (before, token) = rest.split_at(start);
        let end = token.find('}').unwrap_or_else(|| panic!("{}: unterminated {OPEN}", path.display()));
        filled.push_str(before);
        filled.push_str(
            &locked_commit(lock, &token[OPEN.len()..end])
                .unwrap_or_else(|| panic!("{}: Cargo.lock holds no Git commit for package `{}`", path.display(), &token[OPEN.len()..end])),
        );
        rest = &token[end + 1..];
    }
    filled.push_str(rest);
    std::fs::create_dir_all(copy.parent().expect("a copy has a parent"))
        .unwrap_or_else(|error| panic!("create {}: {error}", copy.display()));
    std::fs::write(copy, filled).unwrap_or_else(|error| panic!("write {}: {error}", copy.display()));
    copy.to_path_buf()
}

/// The commit of `package`'s Git source in `lock`: what follows `#` in its `source`.
fn locked_commit(lock: &str, package: &str) -> Option<String> {
    let mut commits = lock.split("[[package]]").filter_map(|entry| {
        let field = |key: &str| {
            entry.lines().find_map(|line| line.strip_prefix(key)?.trim().strip_prefix('=')?.trim().strip_prefix('"')?.strip_suffix('"'))
        };
        (field("name ")? == package)
            .then(|| field("source "))?
            .and_then(|source| source.strip_prefix("git+")?.rsplit_once('#'))
            .map(|(_, commit)| commit.to_owned())
    });
    let commit = commits.next()?;
    commits.all(|other| other == commit).then_some(commit)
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
