//! The build script's tree commit (#4859): a build from a tree without its Git history (the
//! Docker build, the fleet candidate build) names the commit it compiles in
//! `FLOTILLA_TREE_COMMIT`, and that commit is the one the layer fetches, without asking Git.
//! Without the variable the history answers, and a build with neither fails naming the variable.

#[path = "../build/tree_commit.rs"]
mod tree_commit;

use hegel::generators as gs;
use tree_commit::{tree_commit, TREE_COMMIT_VARIABLE};

const HEX: &str = "0123456789abcdef";

fn commit(tc: &hegel::TestCase) -> String {
    (0..40).map(|_| HEX.as_bytes()[tc.draw(gs::integers::<usize>().min_value(0).max_value(15))] as char).collect()
}

/// A value that is not a 40-character lowercase hexadecimal commit: a commit cut short or
/// lengthened, one with an uppercase or non-hexadecimal character, or whitespace around it.
fn not_a_commit(tc: &hegel::TestCase) -> String {
    let mut value = commit(tc);
    match tc.draw(gs::integers::<usize>().min_value(0).max_value(4)) {
        0 => value.truncate(tc.draw(gs::integers::<usize>().min_value(1).max_value(39))),
        1 => value.push_str(&commit(tc)[..tc.draw(gs::integers::<usize>().min_value(1).max_value(24))]),
        2 => {
            let at = tc.draw(gs::integers::<usize>().min_value(0).max_value(39));
            let replacement = ['A', 'F', 'g', 'z', ' ', '-'][tc.draw(gs::integers::<usize>().min_value(0).max_value(5))];
            value.replace_range(at..=at, &replacement.to_string());
        }
        3 => value = format!(" {value}"),
        _ => value.push('\n'),
    }
    value
}

#[hegel::test]
fn a_named_commit_is_the_source_without_asking_git(tc: hegel::TestCase) {
    let given = commit(&tc);
    let found = tree_commit("fearnought", Some(&given), || panic!("Git is not asked when the build names its commit"));
    assert_eq!(found, Ok(given));
}

#[hegel::test]
fn a_named_value_that_is_not_a_commit_fails_naming_it(tc: hegel::TestCase) {
    let given = not_a_commit(&tc);
    let error =
        tree_commit("fearnought", Some(&given), || panic!("Git is not asked when the build names its commit")).expect_err("not a commit");
    assert!(error.contains(TREE_COMMIT_VARIABLE) && error.contains(&format!("{given:?}")), "{error}");
}

#[hegel::test]
fn without_a_named_commit_the_history_answers(tc: hegel::TestCase) {
    let logged = commit(&tc);
    let given = tc.draw(gs::booleans()).then_some("");
    assert_eq!(tree_commit("fearnought", given, || Ok(format!("{logged}\n"))), Ok(logged));
}

#[hegel::test]
fn without_a_named_commit_or_history_the_build_fails_naming_the_variable(tc: hegel::TestCase) {
    // Git missing or the tree without `.git` (an error), or a history with no commit touching
    // the package (empty output).
    let outcome = if tc.draw(gs::booleans()) { Err("cannot run git".to_owned()) } else { Ok(String::new()) };
    let error = tree_commit("fearnought", None, || outcome).expect_err("no source commit");
    assert!(error.contains(TREE_COMMIT_VARIABLE) && error.contains("`fearnought`"), "{error}");
}
