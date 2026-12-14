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
    // The identity is scoped to what cleat compiles (#4791): a commit that
    // changes none of it, as another project's commits in a shared tree, leaves it.
    let tree = run(root, "git", &["rev-parse", "HEAD^{tree}"]);
    let unrelated = run(root, "git", &["commit-tree", &tree, "-p", "HEAD", "-m", "ref-only change"]);
    run(root, "git", &["update-ref", "HEAD", &unrelated]);
    assert_eq!(run(&crate_dir, "cargo", &["run", "--quiet", "--offline"]), old_head, "an unrelated commit must not move the identity");
    // An edit builds dirty at the old commit; committing it is a ref update
    // with no file change, which the cached build must still follow.
    let main = crate_dir.join("src/main.rs");
    fs::write(&main, format!("{}// edited\n", fs::read_to_string(&main).unwrap())).unwrap();
    assert_eq!(run(&crate_dir, "cargo", &["run", "--quiet", "--offline"]), old_head);
    run(root, "git", &["commit", "--quiet", "-am", "edit cleat"]);
    let next_head = run(root, "git", &["rev-parse", "HEAD"]);
    assert_ne!(old_head, next_head);
    assert_eq!(run(&crate_dir, "cargo", &["run", "--quiet", "--offline"]), next_head, "build identity must follow a commit of its sources");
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
