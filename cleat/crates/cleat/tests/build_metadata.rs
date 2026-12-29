//! Exercise Cargo's real invalidation behavior; a path-list unit test cannot
//! establish whether a cached binary refreshes when Git creates a loose ref.
use std::{fs, path::Path, process::Command};

fn run(dir: &Path, program: &str, args: &[&str]) -> String {
    let output = Command::new(program)
        .current_dir(dir)
        .args(args)
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .output()
        .expect("run fixture command");
    assert!(
        output.status.success(),
        "{program} {args:?}:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("UTF-8 output").trim().to_owned()
}

fn check_ref_update(root: &Path) {
    let crate_dir = root.join("crates/cleat");
    let old_head = run(root, "git", &["rev-parse", "HEAD"]);
    // A first build's git status can refresh index stat metadata. Warm Cargo's
    // cache before the ref-only update so that cannot mask a missing ref watch.
    for _ in 0..3 {
        assert_eq!(run(&crate_dir, "cargo", &["run", "--quiet", "--offline"]), old_head);
    }
    let tree = run(root, "git", &["rev-parse", "HEAD^{tree}"]);
    let next_head = run(root, "git", &["commit-tree", &tree, "-p", "HEAD", "-m", "ref-only change"]);
    run(root, "git", &["update-ref", "HEAD", &next_head]);
    assert_ne!(old_head, next_head);
    assert_eq!(run(&crate_dir, "cargo", &["run", "--quiet", "--offline"]), next_head, "build identity must follow a ref-only update");
}

fn check_ref_backend(use_reftable: bool) {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join("repo");
    let crate_dir = root.join("crates/cleat");
    fs::create_dir_all(crate_dir.join("src")).unwrap();
    fs::write(crate_dir.join("Cargo.toml"), "[package]\nname = \"build-identity-fixture\"\nversion = \"0.0.0\"\nedition = \"2021\"\n")
        .unwrap();
    fs::write(crate_dir.join("src/main.rs"), "fn main() { println!(\"{}\", env!(\"CLEAT_GIT_SHA\")); }\n").unwrap();
    fs::write(crate_dir.join("build.rs"), include_str!("../build.rs")).unwrap();
    // build.rs reads the bundled ConPTY pin (ADR 0006).
    fs::create_dir_all(root.join("tools")).unwrap();
    fs::write(root.join("tools/conpty.toml"), include_str!("../../../tools/conpty.toml")).unwrap();
    fs::write(root.join(".gitignore"), "target/\n").unwrap();
    let mut init_args = vec!["init", "--quiet", "--initial-branch=main"];
    if use_reftable {
        init_args.push("--ref-format=reftable");
    }
    run(&root, "git", &init_args);
    run(&root, "git", &["config", "user.name", "Build identity test"]);
    run(&root, "git", &["config", "user.email", "build-test@example.invalid"]);
    run(&root, "git", &["config", "commit.gpgsign", "false"]);
    let hooks = temp.path().join("empty-hooks");
    fs::create_dir(&hooks).unwrap();
    run(&root, "git", &["config", "core.hooksPath", hooks.to_str().unwrap()]);
    run(&crate_dir, "cargo", &["generate-lockfile", "--offline"]);
    run(&root, "git", &["add", "."]);
    run(&root, "git", &["commit", "--quiet", "-m", "fixture"]);
    run(&root, "git", &["pack-refs", "--all", "--prune"]);
    check_ref_update(&root);

    let worktree = temp.path().join("worktree");
    run(&root, "git", &["worktree", "add", "--quiet", "-b", "nested/branch", worktree.to_str().unwrap()]);
    run(&root, "git", &["pack-refs", "--all", "--prune"]);
    check_ref_update(&worktree);
}

#[test]
fn cached_build_follows_packed_refs_becoming_loose_in_checkout_and_worktree() {
    check_ref_backend(false);
}

#[test]
fn cached_build_follows_reftable_updates_in_checkout_and_worktree() {
    let help = Command::new("git").args(["init", "-h"]).output().expect("git init help");
    let help = format!("{}{}", String::from_utf8_lossy(&help.stdout), String::from_utf8_lossy(&help.stderr));
    if !help.contains("--ref-format") {
        eprintln!("skipping reftable fixture: installed Git predates selectable ref formats");
        return;
    }
    check_ref_backend(true);
}

/// The monorepo tree (flotilla-org/flotilla#4791): cleat sits beneath the Git top level,
/// which holds the one Cargo workspace. The identity is the last commit touching the root
/// manifest, the root lock or cleat's crates, exactly what flotilla's
/// ci/cleat-environment/build.sh records with `git log -1 --format=%H -- Cargo.toml
/// Cargo.lock cleat/crates`, including at a pull request's merge commit.
#[test]
fn tree_build_identity_is_scoped_to_cleat_and_the_root_workspace() {
    let temp = tempfile::tempdir().expect("tempdir");
    let tree = temp.path().join("tree");
    let crate_dir = tree.join("cleat/crates/cleat");
    fs::create_dir_all(crate_dir.join("src")).unwrap();
    fs::write(tree.join("Cargo.toml"), "[workspace]\nmembers = [\"cleat/crates/cleat\"]\nresolver = \"2\"\n").unwrap();
    fs::write(crate_dir.join("Cargo.toml"), "[package]\nname = \"build-identity-fixture\"\nversion = \"0.0.0\"\nedition = \"2021\"\n")
        .unwrap();
    fs::write(crate_dir.join("src/main.rs"), "fn main() { println!(\"{} {}\", env!(\"CLEAT_GIT_SHA\"), env!(\"CLEAT_GIT_DIRTY\")); }\n")
        .unwrap();
    fs::write(crate_dir.join("build.rs"), include_str!("../build.rs")).unwrap();
    fs::create_dir_all(tree.join("cleat/tools")).unwrap();
    fs::write(tree.join("cleat/tools/conpty.toml"), include_str!("../../../tools/conpty.toml")).unwrap();
    fs::create_dir_all(tree.join("other")).unwrap();
    fs::write(tree.join("other/README"), "another project\n").unwrap();
    fs::write(tree.join(".gitignore"), "target/\n").unwrap();
    run(&tree, "git", &["init", "--quiet", "--initial-branch=main"]);
    run(&tree, "git", &["config", "user.name", "Build identity test"]);
    run(&tree, "git", &["config", "user.email", "build-test@example.invalid"]);
    run(&tree, "git", &["config", "commit.gpgsign", "false"]);
    let hooks = temp.path().join("empty-hooks");
    fs::create_dir(&hooks).unwrap();
    run(&tree, "git", &["config", "core.hooksPath", hooks.to_str().unwrap()]);
    run(&tree, "cargo", &["generate-lockfile", "--offline"]);
    run(&tree, "git", &["add", "."]);
    run(&tree, "git", &["commit", "--quiet", "-m", "fixture"]);

    let recorded = || run(&tree, "git", &["log", "-1", "--format=%H", "--", "Cargo.toml", "Cargo.lock", "cleat/crates"]);
    let identity = || run(&crate_dir, "cargo", &["run", "--quiet", "--offline"]);
    let commit = |message: &str| {
        run(&tree, "git", &["commit", "--quiet", "-am", message]);
        run(&tree, "git", &["rev-parse", "HEAD"])
    };
    let append = |path: &str, text: &str| {
        let path = tree.join(path);
        fs::write(&path, format!("{}{text}", fs::read_to_string(&path).unwrap())).unwrap();
    };

    let first = run(&tree, "git", &["rev-parse", "HEAD"]);
    assert_eq!(identity(), format!("{first} false"));

    // Another project's commit and edit leave the identity alone.
    append("other/README", "changed\n");
    let unrelated = commit("another project");
    assert_ne!(unrelated, first);
    assert_eq!(identity(), format!("{first} false"), "another project's commit must not move the identity");
    append("other/README", "uncommitted\n");
    assert_eq!(identity(), format!("{first} false"), "another project's edit must not make cleat dirty");
    run(&tree, "git", &["checkout", "--quiet", "--", "other/README"]);

    // An edit of cleat's crates is dirty at the old commit; committing it moves the identity.
    append("cleat/crates/cleat/src/main.rs", "// edited\n");
    assert_eq!(identity(), format!("{first} true"));
    let edited = commit("edit cleat");
    assert_eq!(identity(), format!("{edited} false"));
    assert_eq!(recorded(), edited);

    // A pull request's merge commit, as CI checks out: when only the pull request
    // touches cleat, the identity is the pull request's commit, not the merge.
    run(&tree, "git", &["checkout", "--quiet", "-b", "pr"]);
    append("cleat/crates/cleat/src/main.rs", "// pull request\n");
    let pr = commit("pull request edits cleat");
    run(&tree, "git", &["checkout", "--quiet", "main"]);
    append("other/README", "main moved on\n");
    commit("main edits another project");
    run(&tree, "git", &["merge", "--quiet", "--no-ff", "--no-edit", "pr"]);
    let merge = run(&tree, "git", &["rev-parse", "HEAD"]);
    assert_ne!(merge, pr);
    assert_eq!(recorded(), pr);
    assert_eq!(identity(), format!("{pr} false"));

    // When both sides touch cleat the merge itself is the last commit touching it.
    run(&tree, "git", &["checkout", "--quiet", "-b", "pr2"]);
    append("cleat/crates/cleat/src/main.rs", "// second pull request\n");
    commit("second pull request edits cleat");
    run(&tree, "git", &["checkout", "--quiet", "main"]);
    append("cleat/crates/cleat/Cargo.toml", "# main edits cleat too\n");
    commit("main edits cleat");
    run(&tree, "git", &["merge", "--quiet", "--no-ff", "--no-edit", "pr2"]);
    let merge = run(&tree, "git", &["rev-parse", "HEAD"]);
    assert_eq!(recorded(), merge);
    assert_eq!(identity(), format!("{merge} false"));
}
