// The files a build script watches so that it reruns when the repository's HEAD moves: a
// commit, a checkout, a reset or a ref-only update. Shared by build.rs and its test
// (tests/head_watch.rs); `git` runs Git in the repository and returns its trimmed stdout.

use std::path::{Path, PathBuf};

/// Every returned path exists: Cargo treats a watched path that does not exist as always
/// changed, which would rerun the build script on every Cargo invocation.
pub fn head_watch_paths(root: &Path, git: impl Fn(&[&str]) -> Option<String>) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    // HEAD itself moves on a checkout or a commit on a detached HEAD. A branch moves in its
    // loose ref, in packed-refs, or (with the reftable backend) in its table directory.
    let names = ["HEAD", "packed-refs", "reftable"].into_iter().map(str::to_owned).chain(git(&["symbolic-ref", "-q", "HEAD"]));
    for name in names {
        let Some(path) = git(&["rev-parse", "--git-path", &name]) else { continue };
        // `--git-path` answers relative to `root`; Cargo reads a relative path against the package.
        let mut path = root.join(path);
        // A packed branch has no loose ref until it next moves. Watch its nearest existing
        // directory, which changes when the loose ref is written.
        if name.starts_with("refs/") {
            while !path.exists() && path.pop() {}
        }
        if path.exists() && !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}
