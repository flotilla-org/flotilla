# Monorepo stage 1

`stage1.py` turns the twelve repositories' current heads into one tree: flotilla-org/flotilla's own history, moved beneath `flotilla/` by one rename commit, with each other repository's history merged in beneath its own directory. It builds as one Cargo workspace, and CI runs each project's jobs only when that project is affected (#4791). It reads whatever the heads are when it runs. Nothing in it names a commit, so the same command makes the real tree on the day of the combine.

```sh
python3 -m venv /tmp/stage1-venv && /tmp/stage1-venv/bin/pip install -r ci/monorepo/stage1/requirements.txt
PATH=/tmp/stage1-venv/bin:$PATH python3 ci/monorepo/stage1/stage1.py --work "$(mktemp -d)"
#   --ref NAME=REV     clone that revision instead of repos.toml's ref (main)
#   --source NAME=URL  clone from there instead (a URL or a local path)
#   --no-lock          skip `cargo update`
```

The tree is `<work>/tree` on branch `monorepo-stage1`. Its first-parent line starts at flotilla's main, so it lands as an ordinary pull request against main, merged with a merge commit (the history decision of #4791 as revised on 2026-12-15: flotilla's history is not rewritten; the other repositories' histories are). `<work>/heads.json` records each repository's commit. The tool needs git, git-filter-repo, cargo and the Python packages in `requirements.txt`.

## Steps

Each step is a commit or a merge, so the history shows what the tool did and what was written by hand.

| Step | Module | What it does |
|---|---|---|
| Clone | `stage1.py`, `repos.toml` | Clones each repository at its ref. flotilla comes first and keeps first-parent history. |
| Move flotilla | `stage1.py` | Adds one commit on top of flotilla's head that renames every file to `flotilla/<path>`. flotilla's history is not rewritten, so main's commit ids stay as they are and `git blame` and `git log --follow` reach past the move. |
| Rewrite | `stage1.py` | `git filter-repo --to-subdirectory-filter <name>` moves each other repository's history beneath `<name>/`. |
| Merge | `stage1.py` | Merges each other repository in turn with `--no-ff --allow-unrelated-histories`. |
| Fold | `workspace.py` | Builds one root workspace (decision 1). See the list below. |
| Root files | `root_files.py` | Writes one `rust-toolchain.toml` (one channel; components and targets unioned), one `.cargo/config.toml` (unioned, refusing conflicts), flotilla's nextest configuration, and `/target/` in a root `.gitignore`. |
| Workflows | `workflows.py` | Moves every workflow to the root. See the list below. |
| Lock | `stage1.py` | Runs `cargo update` (decision 5). The lock is generated, never patched. |

The fold step:

- Puts a version-only `[workspace.dependencies]` table at the root. Features stay with each crate.
- Turns git dependencies on tree repositories into in-tree paths.
- Unions the members, excludes and profiles, refusing conflicts.
- Inlines inherited package fields and lints, so nothing changes per crate.
- Checks itself: every crate's dependency declarations from `cargo metadata` (kind, target, features, defaults, optional, compatible version) must be the same before and after the fold.
- Leaves inline, and lists in the commit, any requirement whose majors split, such as `toml` 0.8 and 1.

The workflows step:

- Gives non-flotilla files a `<project>-` prefix and prefixes their names with `<project>:`.
- Runs steps in the project's directory, with `CARGO_TARGET_DIR: ${{ github.workspace }}/<project>/target`, so each project's `target/...` paths still hold, also for a `cargo` run in a crate's own directory.
- Maps paths, `hashFiles` and path-valued action inputs (including `dorny/paths-filter` globs) to tree paths. A run step that names a root file (the lock, the toolchain file, `.cargo/config.toml`, `.config/nextest.toml`) by a relative path names it from the workspace.
- Gives each moved workflow's and job's concurrency group a `<project>-` prefix, so projects that used the same group don't cancel each other.
- Drops checkouts of other tree repositories, because the tree already has them.
- Gates pull request jobs on a `select` job (`flotilla/ci/affected/select-project.sh`).

## Selection

`flotilla/ci/affected/selection.py --gate <project>` decides whether a project's jobs run:

- Every project runs on an event that is not a pull request, or when an input every project reads changes: the lock, the root manifest, the toolchain, `.cargo/`, `.config/nextest.toml`, or flotilla's `ci/affected/` and `ci/toolchain/`.
- Otherwise a project runs when a file beneath it changes, when a changed package or read file reaches one of its packages through Cargo's graph, or when a project it builds against outside Cargo changes (`NON_RUST_READS`: wheelhouse reads cleat, jackstay and binnacle; katzensteg reads cleat and jackstay; flotilla and rigging read cleat).
- A change to a project's own workflow runs only that project.

flotilla's own Test and Clippy job selection (`select-job.sh`) is narrowed to flotilla's packages in the tree.

## Fixes and the trial branch

The tool only does the mechanical steps. A fix that needs judgement is never part of it:

- **A fix that works standalone** lands now as an ordinary pull request in its own repository. It is written to work both in that repository and in the tree. Examples: drydock's tools-image inputs (flotilla-org/drydock#445), rigging's `build-cleat.sh` (flotilla-org/rigging#108), and flotilla's own CI and candidate builds. Once merged, the next run of the tool picks it up from the head.
- **A fix that only makes sense in the tree** is a commit on the trial branch `monorepo-stage1-trial` (flotilla-org/flotilla), on top of the tool's commits. For example, a moved workflow's tree paths. Each commit message says why it cannot land standalone.

When heads move, rebuild the mechanical tree and carry the trial commits onto it:

```sh
work="$(mktemp -d)"
python3 ci/monorepo/stage1/stage1.py --work "$work"   # the mechanical tree, ending at its lock commit
cd "$work/tree"
git fetch https://github.com/flotilla-org/flotilla monorepo-stage1-trial
old=$(git log --format=%H -1 --grep='^monorepo: one Cargo.lock' FETCH_HEAD)   # the old mechanical tree's last commit
git switch -c monorepo-stage1-trial FETCH_HEAD
git rebase --onto monorepo-stage1 "$old"   # resolve, git add <paths>, git rebase --continue
git push --force-with-lease=monorepo-stage1-trial:FETCH_HEAD https://github.com/flotilla-org/flotilla monorepo-stage1-trial
```

During the rebase:
- A trial commit whose fix has landed upstream applies as empty, and git drops it.
- A conflict means a head moved under that fix. Resolve it in place, as with any rebase.
- If the lock moved and a trial commit touched `Cargo.lock`, regenerate the lock with `cargo update`. Never hand-merge it.

## Tests

```sh
PATH=/tmp/stage1-venv/bin:$PATH python3 -m unittest discover -s ci/monorepo/stage1 -p 'test_*.py'
python3 -m unittest discover -s ci/affected -p test_selection.py
python3 -m unittest discover -s ci/build-graph -p test_check.py
```

Stage 2 deletes this directory along with the per-project CI it rewrites.
