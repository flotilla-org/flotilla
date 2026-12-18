// Which commit of the monorepo tree a workspace package's source is fetched at (#4859). Shared
// by build.rs and its test (tests/tree_commit.rs).
//
// A build that names the tree commit it compiles, in `FLOTILLA_TREE_COMMIT`, is built from that
// commit's tree: the Docker build and the fleet candidate build pass it, since neither has the
// tree's history (the Docker context has no `.git`, and the candidate's checkout is one commit
// deep). Otherwise the tree's history answers: `git_log` reads the last commit that touched the
// package, anything it compiles, or the lock. A build with neither has no source to name.

/// The variable that names the tree commit a build compiles.
pub const TREE_COMMIT_VARIABLE: &str = "FLOTILLA_TREE_COMMIT";

/// `given` (the variable's value) when it is set, else what `git_log` reads from the history.
pub fn tree_commit(package: &str, given: Option<&str>, git_log: impl FnOnce() -> Result<String, String>) -> Result<String, String> {
    if let Some(given) = given.filter(|given| !given.is_empty()) {
        return if is_commit(given) {
            Ok(given.to_owned())
        } else {
            Err(format!("{TREE_COMMIT_VARIABLE}={given:?} is not a 40-character lowercase hexadecimal commit"))
        };
    }
    let commit = git_log().map_err(|error| {
        format!("cannot read the tree commit of package `{package}` from Git ({}); a build without the tree's history names it in {TREE_COMMIT_VARIABLE}", error.trim())
    })?;
    let commit = commit.trim();
    if !is_commit(commit) {
        return Err(format!(
            "no commit touches package `{package}`; a build without the tree's history names it in {TREE_COMMIT_VARIABLE}"
        ));
    }
    Ok(commit.to_owned())
}

fn is_commit(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}
