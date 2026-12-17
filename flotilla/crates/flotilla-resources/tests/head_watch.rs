//! The build script's HEAD watch (#4791, answer 6): in the monorepo tree the fearnought layer
//! embeds the tree's commit, so the script must rerun whenever HEAD moves. Cargo reruns it when
//! a watched path changes, so every way a commit lands must change one of the watched paths, and
//! every watched path must exist (Cargo treats a missing one as always changed).

#[path = "../build/head_watch.rs"]
mod head_watch;

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use rstest::rstest;

fn git(directory: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git").current_dir(directory).args(args).output().expect("run git");
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned()).filter(|output| !output.is_empty())
}

fn git_ok(directory: &Path, args: &[&str]) {
    let status = Command::new("git").current_dir(directory).args(args).status().expect("run git");
    assert!(status.success(), "git {args:?} in {}", directory.display());
}

fn commit(directory: &Path, message: &str) {
    git_ok(directory, &["-c", "user.name=t", "-c", "user.email=t@invalid", "commit", "--quiet", "--allow-empty", "-m", message]);
}

/// What Cargo would compare: each watched file's bytes, and each watched directory's files.
fn snapshot(paths: &[PathBuf]) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(path: &Path, into: &mut BTreeMap<PathBuf, Vec<u8>>) {
        if path.is_dir() {
            for entry in fs::read_dir(path).expect("read dir") {
                walk(&entry.expect("entry").path(), into);
            }
        } else {
            into.insert(path.to_owned(), fs::read(path).expect("read watched file"));
        }
    }
    let mut into = BTreeMap::new();
    for path in paths {
        walk(path, &mut into);
    }
    into
}

#[derive(Debug, Clone, Copy)]
enum Layout {
    /// A branch whose ref is a loose file.
    LooseBranch,
    /// A branch packed into packed-refs, with no loose ref until it moves.
    PackedBranch,
    /// A detached HEAD, which moves in HEAD itself.
    Detached,
    /// A linked worktree: HEAD is the worktree's, the branch ref the common directory's.
    LinkedWorktree,
}

#[rstest]
#[case::loose_branch(Layout::LooseBranch)]
#[case::packed_branch(Layout::PackedBranch)]
#[case::detached(Layout::Detached)]
#[case::linked_worktree(Layout::LinkedWorktree)]
fn a_commit_changes_a_watched_path(#[case] layout: Layout) {
    let scratch = tempfile::tempdir().expect("scratch");
    let main = scratch.path().join("main");
    fs::create_dir(&main).expect("create repository");
    git_ok(&main, &["init", "--quiet", "--initial-branch=main"]);
    commit(&main, "first");
    let checkout = match layout {
        Layout::LooseBranch => main.clone(),
        Layout::PackedBranch => {
            git_ok(&main, &["pack-refs", "--all"]);
            assert!(!main.join(".git/refs/heads/main").exists(), "the branch is packed");
            main.clone()
        }
        Layout::Detached => {
            git_ok(&main, &["checkout", "--quiet", "--detach"]);
            main.clone()
        }
        Layout::LinkedWorktree => {
            let linked = scratch.path().join("linked");
            git_ok(&main, &["worktree", "add", "--quiet", "-b", "side", linked.to_str().expect("UTF-8 path")]);
            linked
        }
    };
    let watched = head_watch::head_watch_paths(&checkout, |args| git(&checkout, args));
    assert!(!watched.is_empty(), "{layout:?}: something is watched");
    for path in &watched {
        assert!(path.exists(), "{layout:?}: watched path {} exists", path.display());
    }
    let before = snapshot(&watched);
    // Nothing moved: nothing watched changed.
    assert_eq!(snapshot(&head_watch::head_watch_paths(&checkout, |args| git(&checkout, args))), before);
    commit(&checkout, "second");
    assert_ne!(snapshot(&watched), before, "{layout:?}: a commit changes a watched path: {watched:?}");
}
