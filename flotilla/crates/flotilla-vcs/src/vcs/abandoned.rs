//! What a checkout's removal would lose, and keeping it (#5077).
//!
//! A removal keeps only source edits that exist nowhere else: commits on no remote and not in a
//! change request flotilla observed as merged, every change to a tracked file, and new files Git
//! does not ignore of at most [`MAX_NEW_FILE_BYTES`]. Generated briefs, directories holding a valid
//! `CACHEDIR.TAG` and larger new files are not edits, and are never read into Git. What is kept is
//! one commit on top of the checkout's HEAD, made through a scratch index, under
//! `refs/flotilla/abandoned/<owner>/<checkout>` in the clone that outlives the checkout.

use std::{path::Path, time::SystemTime};

use flotilla_provider_runtime::{command_channel_label, CommandRunner};
use tracing::info;

use super::{GitCliBackend, RemovalContext, SavedWorkKeeper, VcsBackend};

/// The namespace of saved work in a clone.
pub(super) const ABANDONED_REFS: &str = "refs/flotilla/abandoned/";
/// The largest new file a removal keeps as an edit. A starting guess (#5077): one constant, no
/// setting.
pub(super) const MAX_NEW_FILE_BYTES: u64 = 1024 * 1024;
/// The first line of a valid cache directory tag (<https://bford.info/cachedir/>).
const CACHEDIR_SIGNATURE: &str = "Signature: 8a477f597d28d172789f06886806bc55";
/// Generated briefs are not work.
const BRIEFS: &str = ".flotilla/briefs";
/// The reflog message a save writes; the sweep ages a ref by its newest reflog entry.
const SAVED_MESSAGE: &str = "flotilla: work saved at checkout removal";

/// What a removal of one worktree would lose.
#[derive(Debug, Default)]
pub(super) struct Unsaved {
    /// Whether any tracked file differs from HEAD.
    tracked_edits: bool,
    /// New files that are edits, relative to the worktree.
    new_files: Vec<String>,
    /// New files too large to be edits, with their sizes in bytes.
    skipped: Vec<(String, u64)>,
    /// Commits on no remote and not in a merged change request, beyond HEAD's own, that are kept
    /// as further parents: a clone's other branches and worktrees.
    other_tips: Vec<String>,
    /// Whether HEAD holds commits on no remote and not in a merged change request.
    head_unsaved: bool,
}

impl Unsaved {
    fn loose(&self) -> bool {
        self.tracked_edits || !self.new_files.is_empty()
    }

    /// Whether anything would be lost.
    pub(super) fn any(&self) -> bool {
        self.loose() || self.head_unsaved || !self.other_tips.is_empty()
    }

    /// Keeps the work of another worktree at `at`, inside this one, judged as `other`: its
    /// [`snapshot`] `commit` becomes a further parent, and its large new files are named with
    /// this worktree's.
    pub(super) fn absorb(&mut self, at: &str, other: Unsaved, commit: String) {
        if !self.other_tips.contains(&commit) {
            self.other_tips.push(commit);
        }
        self.skipped.extend(other.skipped.into_iter().map(|(path, size)| (format!("{at}/{path}"), size)));
    }

    /// The one line a removal logs when the only new files are too large to keep.
    pub(super) fn log_skipped_only(&self, target: &str) {
        if !self.any() && !self.skipped.is_empty() {
            info!(checkout = %target, skipped = %describe_skipped(&self.skipped), "checkout removed; its only new files were too large to keep");
        }
    }
}

/// The ref saved work of checkout `checkout` held for `owner` goes under. Each name becomes one
/// valid ref component.
pub(super) fn abandoned_ref(context: &RemovalContext<'_>) -> String {
    format!("{ABANDONED_REFS}{}/{}", ref_component(context.owner), ref_component(context.checkout))
}

fn ref_component(name: &str) -> String {
    let mut component: String = name
        .chars()
        .map(|character| if character.is_ascii_alphanumeric() || "-_.#+=,%".contains(character) { character } else { '-' })
        .collect();
    while component.contains("..") {
        component = component.replace("..", "-");
    }
    let component = component.trim_start_matches('.').to_string();
    if component.is_empty() || component.ends_with('.') || component.ends_with(".lock") {
        format!("{component}-")
    } else {
        component
    }
}

/// Judges what removing the worktree at `worktree` would lose. `tips` are the commits it holds
/// besides its HEAD (a clone's branches and other worktrees' HEADs); `merged_head` is the head at
/// which a change request flotilla observed as merged was merged; `excluded` are paths, relative to the
/// worktree, that belong to other worktrees. Errors are Git's: a directory it cannot read.
pub(super) async fn unsaved(
    runner: &dyn CommandRunner,
    worktree: &Path,
    tips: &[String],
    merged_head: Option<&str>,
    excluded: &[String],
) -> Result<Unsaved, String> {
    let backend = GitCliBackend::checkout_root(worktree, runner);
    let mut pathspec = vec![".".to_string(), format!(":(exclude,literal){BRIEFS}")];
    pathspec.extend(excluded.iter().map(|path| format!(":(exclude,literal){path}")));
    let mut args = vec!["status", "--porcelain", "-z", "--untracked-files=no", "--"];
    args.extend(pathspec.iter().map(String::as_str));
    let status = backend.output(&args).await?;
    if !status.success() {
        return Err(super::non_empty_output_or("git status failed", &status.stderr));
    }
    let tracked_edits = !status.stdout.is_empty();
    let (new_files, skipped) = new_files(runner, worktree, &mut pathspec).await?;

    // Commits a merged change request holds are in its target, whether or not its branch is still
    // on the remote; a merged head this clone never held excludes nothing.
    let mut landed = vec!["--remotes".to_string()];
    if let Some(head) = merged_head {
        if backend.output(&["cat-file", "-e", &format!("{head}^{{commit}}")]).await.is_ok_and(|output| output.success()) {
            landed.push(head.to_string());
        }
    }
    let beyond = |tip: &str| {
        let mut args = vec!["rev-list".to_string(), "--count".into(), tip.to_string(), "--not".into()];
        args.extend(landed.iter().cloned());
        args
    };
    let count = |args: Vec<String>| {
        let backend = &backend;
        async move {
            let args = args.iter().map(String::as_str).collect::<Vec<_>>();
            let count = backend.run(&args).await?;
            count.trim().parse::<usize>().map_err(|_| format!("could not parse unpushed commit count: {}", count.trim()))
        }
    };
    let head_unsaved = count(beyond("HEAD")).await? > 0;
    let mut other_tips = Vec::new();
    for tip in tips {
        // A tag of a tree or blob holds no commit.
        let peeled = backend.output(&["rev-parse", "--verify", "--quiet", &format!("{tip}^{{commit}}")]).await?;
        let commit = peeled.stdout.trim().to_string();
        if !peeled.success() || commit.is_empty() || other_tips.contains(&commit) {
            continue;
        }
        let mut args = beyond(&commit);
        args.push("HEAD".into());
        if count(args).await? > 0 {
            other_tips.push(commit);
        }
    }
    Ok(Unsaved { tracked_edits, new_files, skipped, other_tips, head_unsaved })
}

/// The new files in `worktree` that Git does not ignore and `pathspec` selects: those that are
/// edits, and those too large to be, with their sizes. Directories holding a valid cache tag are
/// excluded from `pathspec` as they are found, so Git never lists their contents; embedded
/// repositories are not files.
async fn new_files(
    runner: &dyn CommandRunner,
    worktree: &Path,
    pathspec: &mut Vec<String>,
) -> Result<(Vec<String>, Vec<(String, u64)>), String> {
    let backend = GitCliBackend::checkout_root(worktree, runner);
    // Untracked directories, whole: a tagged one is never walked.
    let top = untracked(&backend, true, pathspec).await?;
    if top.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let directories = entries(&top).filter(|entry| entry.ends_with('/')).map(str::to_owned).collect::<Vec<_>>();
    // Each untracked directory may be a cache, and so may any directory above an untracked
    // entry: a tracked directory is never listed whole.
    let mut candidates = std::collections::BTreeSet::new();
    for entry in entries(&top) {
        let mut at = entry.trim_end_matches('/');
        if entry.ends_with('/') {
            candidates.insert(format!("{at}/CACHEDIR.TAG"));
        }
        while let Some((parent, _)) = at.rsplit_once('/') {
            candidates.insert(format!("{parent}/CACHEDIR.TAG"));
            at = parent;
        }
    }
    let candidates = candidates.into_iter().collect::<Vec<_>>();
    let tagged = valid_tags(runner, worktree, &candidates).await?;
    let hidden = |path: &str| tagged.iter().any(|tag| path.starts_with(tag.trim_end_matches("CACHEDIR.TAG")));
    let open = directories.iter().filter(|directory| !hidden(directory)).collect::<Vec<_>>();
    let mut tags = tagged;
    if !open.is_empty() {
        let mut args = vec!["--".to_string()];
        args.extend(open.iter().map(|directory| format!("./{directory}")));
        args.extend(["-name", ".git", "-prune", "-o", "-name", "CACHEDIR.TAG", "-type", "f", "-print0"].map(str::to_owned));
        let args = args.iter().map(String::as_str).collect::<Vec<_>>();
        let found = runner.run("find", &args, worktree, &command_channel_label("find", &args)).await?;
        let found = entries(&found).map(|path| path.trim_start_matches("./").to_owned()).collect::<Vec<_>>();
        tags.extend(valid_tags(runner, worktree, &found).await?);
    }
    for tag in &tags {
        let directory = tag.strip_suffix("/CACHEDIR.TAG").unwrap_or(tag);
        pathspec.push(format!(":(exclude,literal){directory}"));
    }
    let listed = untracked(&backend, false, pathspec).await?;
    // An embedded repository is listed as its directory.
    let files = entries(&listed).filter(|entry| !entry.ends_with('/')).map(str::to_owned).collect::<Vec<_>>();
    let large = large_files(runner, worktree, &files).await?;
    let kept = files.into_iter().filter(|file| !large.iter().any(|(path, _)| path == file)).collect();
    Ok((kept, large))
}

/// Git's listing of the new files `pathspec` selects that it does not ignore; with `directories`,
/// a wholly untracked directory is listed as itself.
async fn untracked(backend: &GitCliBackend<'_>, directories: bool, pathspec: &[String]) -> Result<String, String> {
    let mut args = vec!["ls-files", "--others", "--exclude-standard", "-z"];
    if directories {
        args.extend(["--directory", "--no-empty-directory"]);
    }
    args.push("--");
    args.extend(pathspec.iter().map(String::as_str));
    backend.run(&args).await
}

fn entries(listing: &str) -> impl Iterator<Item = &str> {
    listing.split('\0').filter(|entry| !entry.is_empty())
}

/// Those of the files `candidates`, relative to `worktree`, that are cache directory tags whose
/// first line is the signature; a missing candidate is none.
async fn valid_tags(runner: &dyn CommandRunner, worktree: &Path, candidates: &[String]) -> Result<Vec<String>, String> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let script = format!(
        r#"for tag; do [ -f "$tag" ] && [ ! -L "$tag" ] && [ "$(head -c {} -- "$tag" 2>/dev/null)" = "{CACHEDIR_SIGNATURE}" ] && printf '%s\0' "$tag"; done; exit 0"#,
        CACHEDIR_SIGNATURE.len()
    );
    let mut args = vec!["-c", script.as_str(), "flotilla-cachedir-tags"];
    args.extend(candidates.iter().map(String::as_str));
    let valid = runner.run("sh", &args, worktree, &command_channel_label("sh", &args)).await?;
    Ok(entries(&valid).map(str::to_owned).collect())
}

/// Those of the regular files `files`, relative to `worktree`, larger than
/// [`MAX_NEW_FILE_BYTES`], with their sizes. A symbolic link is never large: its target is not
/// read.
async fn large_files(runner: &dyn CommandRunner, worktree: &Path, files: &[String]) -> Result<Vec<(String, u64)>, String> {
    let mut large = Vec::new();
    // Bounded batches keep each command line short.
    for batch in files.chunks(512) {
        let script = format!(
            r#"for file; do if [ -f "$file" ] && [ ! -L "$file" ]; then size=$(wc -c < "$file" | tr -d ' ') || exit 1; [ "$size" -gt {MAX_NEW_FILE_BYTES} ] && printf '%s\0%s\0' "$file" "$size"; fi; done; exit 0"#
        );
        let mut args = vec!["-c", script.as_str(), "flotilla-large-files"];
        args.extend(batch.iter().map(String::as_str));
        let sized = runner.run("sh", &args, worktree, &command_channel_label("sh", &args)).await?;
        let mut fields = entries(&sized);
        while let (Some(path), Some(size)) = (fields.next(), fields.next()) {
            let size = size.trim().parse::<u64>().map_err(|_| format!("could not read the size of {path}: {size}"))?;
            large.push((path.to_owned(), size));
        }
    }
    Ok(large)
}

fn describe_skipped(skipped: &[(String, u64)]) -> String {
    skipped.iter().map(|(path, size)| format!("{path} ({size} bytes)")).collect::<Vec<_>>().join(", ")
}

/// One commit of `unsaved`, judged in the worktree at `worktree`: its loose files on its HEAD,
/// made through a scratch index so the worktree's own index is left as it is, with its other tips
/// as further parents; HEAD itself when there is nothing to add. It takes HEAD's dates, so the
/// same work always makes the same commit.
pub(super) async fn snapshot(runner: &dyn CommandRunner, worktree: &Path, unsaved: &Unsaved) -> Result<String, String> {
    let backend = GitCliBackend::checkout_root(worktree, runner);
    let head = backend.run(&["rev-parse", "--verify", "HEAD^{commit}"]).await?.trim().to_string();
    if !unsaved.loose() && unsaved.other_tips.is_empty() {
        return Ok(head);
    }
    let tree = if unsaved.loose() {
        scratch_tree(runner, worktree, unsaved).await?
    } else {
        backend.run(&["rev-parse", "--verify", "HEAD^{tree}"]).await?.trim().to_string()
    };
    let dated = backend.run(&["log", "-1", "--format=@%ct %cz", "HEAD"]).await?;
    let author_date = format!("GIT_AUTHOR_DATE={}", dated.trim());
    let committer_date = format!("GIT_COMMITTER_DATE={}", dated.trim());
    let message = commit_message(unsaved);
    let checkout = worktree.to_str().ok_or_else(|| "checkout path is not valid UTF-8".to_string())?;
    let mut command = vec![
        author_date.as_str(),
        committer_date.as_str(),
        "git",
        "-C",
        checkout,
        "--git-dir=.git",
        "-c",
        "user.name=flotilla",
        "-c",
        "user.email=flotilla@localhost",
        "commit-tree",
        tree.as_str(),
        "-m",
        message.as_str(),
        "-p",
        head.as_str(),
    ];
    for parent in &unsaved.other_tips {
        command.extend(["-p", parent.as_str()]);
    }
    let commit = runner.run("env", &command, Path::new("/"), &command_channel_label("env", &command)).await?;
    Ok(commit.trim().to_string())
}

/// Keeps `unsaved`, judged in the worktree at `worktree`, under `reference` as [`snapshot`]
/// makes it, returning the commit. A ref already holding it is left as it is, so a repeated
/// removal makes no second save.
pub(super) async fn save(runner: &dyn CommandRunner, worktree: &Path, unsaved: &Unsaved, reference: &str) -> Result<String, String> {
    let backend = GitCliBackend::checkout_root(worktree, runner);
    let commit = snapshot(runner, worktree, unsaved).await?;
    let existing = backend.output(&["rev-parse", "--verify", "--quiet", &format!("{reference}^{{commit}}")]).await?;
    if !existing.success() || existing.stdout.trim() != commit {
        backend.run(&["update-ref", "--create-reflog", "-m", SAVED_MESSAGE, reference, &commit]).await?;
    }
    Ok(commit)
}

fn commit_message(unsaved: &Unsaved) -> String {
    let mut message = String::from("Work saved when its checkout was removed\n");
    if !unsaved.skipped.is_empty() {
        message.push_str(&format!("\nNew files over {MAX_NEW_FILE_BYTES} bytes, not saved:\n"));
        for (path, size) in &unsaved.skipped {
            message.push_str(&format!("  {path} ({size} bytes)\n"));
        }
    }
    message
}

/// The tree of HEAD with the worktree's tracked changes and the new files `unsaved` keeps,
/// written through a scratch index beside the worktree's own.
async fn scratch_tree(runner: &dyn CommandRunner, worktree: &Path, unsaved: &Unsaved) -> Result<String, String> {
    let backend = GitCliBackend::checkout_root(worktree, runner);
    let git_path = |name: &'static str| {
        let backend = &backend;
        async move {
            let path = backend.run(&["rev-parse", "--path-format=absolute", "--git-path", name]).await?;
            Ok::<_, String>(path.trim().to_string())
        }
    };
    let index = git_path("index").await?;
    let scratch = git_path("flotilla-removal-index").await?;
    let list = git_path("flotilla-removal-paths").await?;
    let written = async {
        // The worktree's own index carries its files' stat data, so unchanged files are not read
        // again; a worktree without one starts from HEAD.
        if runner.path_exists(Path::new(&index)).await? {
            let args = ["--", index.as_str(), scratch.as_str()];
            runner.run("cp", &args, Path::new("/"), &command_channel_label("cp", &args)).await?;
        } else {
            with_index(runner, worktree, &scratch, &["read-tree", "HEAD"]).await?;
        }
        // Changed tracked files, named: `add --update` with a pathspec refuses one nothing tracked
        // matches, as in a checkout whose only files are new.
        let changed = with_index(
            runner,
            worktree,
            &scratch,
            &["diff-files", "--name-only", "-z", "--no-renames", "--", ".", &format!(":(exclude,literal){BRIEFS}")],
        )
        .await?;
        let paths = changed
            .split('\0')
            .filter(|path| !path.is_empty())
            .chain(unsaved.new_files.iter().map(String::as_str))
            .map(|path| format!("{path}\0"))
            .collect::<String>();
        if !paths.is_empty() {
            runner.write_file(Path::new(&list), &paths).await?;
            let from = format!("--pathspec-from-file={list}");
            with_index(runner, worktree, &scratch, &["--literal-pathspecs", "add", &from, "--pathspec-file-nul"]).await?;
        }
        with_index(runner, worktree, &scratch, &["write-tree"]).await
    }
    .await;
    let args = ["-f", "--", scratch.as_str(), list.as_str()];
    let removed = runner.run("rm", &args, Path::new("/"), &command_channel_label("rm", &args)).await;
    let tree = written?;
    removed?;
    Ok(tree.trim().to_string())
}

/// Runs Git in the worktree at `worktree` with `index` as its index.
async fn with_index(runner: &dyn CommandRunner, worktree: &Path, index: &str, args: &[&str]) -> Result<String, String> {
    let checkout = worktree.to_str().ok_or_else(|| "checkout path is not valid UTF-8".to_string())?;
    let variable = format!("GIT_INDEX_FILE={index}");
    let mut command = vec![variable.as_str(), "git", "-C", checkout, "--git-dir=.git"];
    command.extend_from_slice(args);
    runner.run("env", &command, Path::new("/"), &command_channel_label("env", &command)).await
}

/// Copies `reference` from the clone at `from` into the clone at `into`, which outlives it, with
/// a reflog entry dating the save there.
pub(super) async fn copy_saved(runner: &dyn CommandRunner, from: &Path, into: &Path, reference: &str, commit: &str) -> Result<(), String> {
    let into = into.to_str().ok_or_else(|| "clone path is not valid UTF-8".to_string())?;
    let from = from.to_str().ok_or_else(|| "checkout path is not valid UTF-8".to_string())?;
    let held = |args: &[&str]| {
        let mut command = vec!["--git-dir".to_owned(), into.to_owned()];
        command.extend(args.iter().map(|arg| (*arg).to_owned()));
        command
    };
    let run = |command: Vec<String>| async move {
        let command = command.iter().map(String::as_str).collect::<Vec<_>>();
        runner.run("git", &command, Path::new("/"), &command_channel_label("git", &command)).await
    };
    let existing = run(held(&["rev-parse", "--verify", "--quiet", reference])).await.unwrap_or_default();
    if existing.trim() == commit {
        return Ok(());
    }
    run(held(&["fetch", "--no-tags", "--", from, reference])).await?;
    run(held(&["update-ref", "--create-reflog", "-m", SAVED_MESSAGE, reference, commit])).await.map(|_| ())
}

/// Carries `reference`, at `commit`, from the clone at `from` (reached through `runner`) into
/// `keeper`'s clone, which outlives it, with a reflog entry dating the save there: as a bundle of
/// the commits the keeper lacks, written in `from`, copied out through `runner` and fetched by the
/// keeper. A keeper already holding the commit only gains the ref.
pub(super) async fn carry_saved(
    runner: &dyn CommandRunner,
    from: &Path,
    keeper: &SavedWorkKeeper<'_>,
    reference: &str,
    commit: &str,
) -> Result<(), String> {
    let into = keeper.clone.to_str().ok_or_else(|| "keeping clone path is not valid UTF-8".to_string())?;
    let kept = |args: &[&str]| {
        let mut command = vec!["--git-dir".to_owned(), into.to_owned()];
        command.extend(args.iter().map(|arg| (*arg).to_owned()));
        command
    };
    let keeping = |command: Vec<String>| async move {
        let args = command.iter().map(String::as_str).collect::<Vec<_>>();
        keeper.runner.run_output("git", &args, Path::new("/"), &command_channel_label("git", &args)).await
    };
    let held = keeping(kept(&["rev-parse", "--verify", "--quiet", &format!("{reference}^{{commit}}")])).await?;
    if held.success() && held.stdout.trim() == commit {
        return Ok(());
    }
    if !keeping(kept(&["cat-file", "-e", &format!("{commit}^{{commit}}")])).await?.success() {
        let backend = GitCliBackend::checkout_root(from, runner);
        let git_path = |name: &'static str| {
            let backend = &backend;
            async move { Ok::<_, String>(backend.run(&["rev-parse", "--path-format=absolute", "--git-path", name]).await?.trim().to_string()) }
        };
        let tips_file = git_path("flotilla-removal-tips").await?;
        let bundle = git_path("flotilla-removal.bundle").await?;
        let received = format!("{}/flotilla-removal-{}.bundle", into.trim_end_matches('/'), std::process::id());
        let carried = async {
            // The keeper's tips, so the bundle carries only what it lacks; those this clone does
            // not have cannot bound the bundle and are dropped.
            let listed = keeping(kept(&["for-each-ref", "--format=%(objectname)", "refs/heads", "refs/remotes", ABANDONED_REFS])).await?;
            if !listed.success() {
                return Err(super::non_empty_output_or("listing the keeping clone's refs failed", &listed.stderr));
            }
            runner.write_file(Path::new(&tips_file), &listed.stdout).await?;
            let checkout = from.to_str().ok_or_else(|| "checkout path is not valid UTF-8".to_string())?;
            let script = r#"git -C "$1" --git-dir=.git cat-file --batch-check='%(objecttype) %(objectname)' < "$2" | sed -n 's/^commit /^/p' | git -C "$1" --git-dir=.git bundle create "$3" "$4" --stdin"#;
            let args = ["-c", script, "flotilla-carry-saved", checkout, tips_file.as_str(), bundle.as_str(), reference];
            runner.run("sh", &args, Path::new("/"), &command_channel_label("sh", &args)).await?;
            runner.read_file_to(Path::new(&bundle), Path::new(&received)).await?;
            let fetched = keeping(kept(&["fetch", "--no-tags", "--", &received, reference])).await?;
            if !fetched.success() {
                return Err(super::non_empty_output_or("fetching saved work into the keeping clone failed", &fetched.stderr));
            }
            Ok(())
        }
        .await;
        let args = ["-f", "--", tips_file.as_str(), bundle.as_str()];
        let removed = runner.run("rm", &args, Path::new("/"), &command_channel_label("rm", &args)).await;
        let args = ["-f", "--", received.as_str()];
        let dropped = keeper.runner.run("rm", &args, Path::new("/"), &command_channel_label("rm", &args)).await;
        carried?;
        removed?;
        dropped?;
    }
    let updated = keeping(kept(&["update-ref", "--create-reflog", "-m", SAVED_MESSAGE, reference, commit])).await?;
    if !updated.success() {
        return Err(super::non_empty_output_or("keeping saved work failed", &updated.stderr));
    }
    Ok(())
}

/// Deletes the saved work in the clone at `clone` saved more than `retention_days` before `now`,
/// as its newest reflog entry (written with every save) dates the save, returning the refs
/// deleted. Git's own cleanup then drops their objects. A clone not there holds none.
pub async fn prune_abandoned_work(
    runner: &dyn CommandRunner,
    clone: &Path,
    retention_days: u64,
    now: SystemTime,
) -> Result<Vec<String>, String> {
    if !runner.path_exists(clone).await? {
        return Ok(Vec::new());
    }
    let backend = GitCliBackend::explicit_checkout(clone, runner);
    let now = now.duration_since(SystemTime::UNIX_EPOCH).map_err(|error| error.to_string())?.as_secs();
    let retention = retention_days.saturating_mul(24 * 60 * 60);
    let listing = backend.run(&["for-each-ref", "--format=%(refname)", ABANDONED_REFS]).await?;
    let mut deleted = Vec::new();
    for reference in listing.lines().filter(|line| !line.is_empty()) {
        let logged = backend.run(&["reflog", "show", "--date=unix", "--format=%gd", "-n", "1", reference]).await?;
        let saved_at = logged
            .trim()
            .rsplit_once("@{")
            .and_then(|(_, at)| at.strip_suffix('}'))
            .and_then(|at| at.parse::<u64>().ok())
            .ok_or_else(|| format!("saved work {reference} has no reflog entry dating its save"))?;
        if now.saturating_sub(saved_at) > retention {
            backend.delete_ref(reference).await?;
            deleted.push(reference.to_owned());
        }
    }
    Ok(deleted)
}
