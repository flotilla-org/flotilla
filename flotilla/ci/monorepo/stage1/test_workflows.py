"""Tests for workflows.py: moving each project's workflows to the tree root (#4791).

Run: cd ci/monorepo/stage1 && python -m unittest discover -p 'test_*.py'
Each test writes synthetic workflow YAML into a temporary tree and runs `move`
(or a Rewriter method directly for the pure path and script mappings).
"""

from __future__ import annotations

import tempfile
import textwrap
import unittest
from pathlib import Path

import workflows
from workflows import PACKAGES, PROJECT_PACKAGES, Rewriter, is_ci, move

PROJECTS = ["flotilla", "cleat", "rigging", "wheelhouse", "jackstay"]
GATE = "needs.select.outputs.selected == 'true'"


def target(project: str, forge: str = "github") -> str:
    return "${{ " + forge + ".workspace }}/" + project + "/target"


class TreeCase(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.tree = Path(directory.name)
        for project in PROJECTS:
            (self.tree / project).mkdir()

    def write(self, relative: str, text: str = "") -> Path:
        path = self.tree / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(textwrap.dedent(text).lstrip())
        return path

    def moved(self, project: str, text: str, name: str = "ci.yml", forge: str = ".github") -> dict:
        """Move one workflow; return the rewritten document."""
        self.write(f"{project}/{forge}/workflows/{name}", text)
        move(self.tree, PROJECTS)
        destination = self.tree / forge / "workflows" / (name if project == "flotilla" else f"{project}-{name}")
        return workflows.yaml().load(destination.read_text())

    def job(self, project: str, steps: str, extra: str = "", workflow: str = "") -> dict:
        """Move a non-gated (dispatch-only) workflow with one job; return that job."""
        text = (f"name: W\non: workflow_dispatch\n{textwrap.dedent(workflow)}jobs:\n  j:\n    runs-on: ubuntu-latest\n"
                + textwrap.indent(textwrap.dedent(extra), "    ")
                + "    steps:\n" + textwrap.indent(textwrap.dedent(steps), "      "))
        return self.moved(project, text)["jobs"]["j"]


class PathTest(TreeCase):
    # Behaviour: a repository-relative path names the same file in the tree: it
    # gains the project prefix, except the lock, toolchain, Cargo and nextest
    # configuration (now at the root) and a Cargo.toml the project no longer has;
    # a workflow path names the moved file (flotilla keeps names, globs stay);
    # negation is kept; absolute, home, expression, variable and URL paths are untouched.
    # Generator: project (flotilla / other) x manifest present / absent x path kind.
    CASES = [
        # project, has Cargo.toml, path, expected
        ("cleat", True, "src/**", "cleat/src/**"),
        ("cleat", True, "./src/main.rs", "cleat/src/main.rs"),
        ("cleat", True, "!docs/**", "!cleat/docs/**"),
        ("cleat", True, "Cargo.lock", "Cargo.lock"),
        ("cleat", True, "rust-toolchain.toml", "rust-toolchain.toml"),
        ("cleat", True, ".cargo/config.toml", ".cargo/config.toml"),
        ("cleat", True, ".config/nextest.toml", ".config/nextest.toml"),
        ("cleat", True, "Cargo.toml", "cleat/Cargo.toml"),
        ("cleat", False, "Cargo.toml", "Cargo.toml"),
        ("cleat", False, "crates/x/Cargo.toml", "cleat/crates/x/Cargo.toml"),
        ("cleat", True, ".github/workflows/ci.yml", ".github/workflows/cleat-ci.yml"),
        ("cleat", True, "!.forgejo/workflows/ci.yml", "!.forgejo/workflows/cleat-ci.yml"),
        ("cleat", True, ".github/workflows/*.yml", ".github/workflows/*.yml"),
        ("cleat", True, ".github/actions/setup/action.yml", "cleat/.github/actions/setup/action.yml"),
        ("flotilla", True, ".github/workflows/ci.yml", ".github/workflows/ci.yml"),
        ("flotilla", True, "crates/**", "flotilla/crates/**"),
        ("cleat", True, "/usr/bin/x", "/usr/bin/x"),
        ("cleat", True, "~/.cargo/registry", "~/.cargo/registry"),
        ("cleat", True, "${{ runner.temp }}/x", "${{ runner.temp }}/x"),
        ("cleat", True, "$RUNNER_TEMP/x", "$RUNNER_TEMP/x"),
        ("cleat", True, "https://example.com/x", "https://example.com/x"),
        ("cleat", True, "", ""),
    ]

    def test_path(self):
        for project, manifest, value, expected in self.CASES:
            with self.subTest(project=project, manifest=manifest, value=value):
                with tempfile.TemporaryDirectory() as directory:
                    tree = Path(directory)
                    (tree / project).mkdir()
                    if manifest:
                        (tree / project / "Cargo.toml").write_text("")
                    self.assertEqual(Rewriter(tree, project, PROJECTS, "github").path(value), expected)


class RunTest(TreeCase):
    # Behaviour: a cargo command over the whole workspace names the project's
    # packages instead; `cargo fmt` (with or without --all) does too unless it
    # already names a package; other commands and words are untouched; when the
    # project has no Cargo.toml of its own, `-f Cargo.toml` names the root's.
    # Generator: every rewritten subcommand, toolchain override, fmt forms, non-matches.
    CASES = [
        # has Cargo.toml, script, expected
        (True, "cargo build --workspace --locked", f"cargo build {PACKAGES} --locked"),
        (True, "cargo check --workspace", f"cargo check {PACKAGES}"),
        (True, "cargo clippy --workspace --all-targets -- -D warnings", f"cargo clippy {PACKAGES} --all-targets -- -D warnings"),
        (True, "cargo test --locked --workspace", f"cargo test --locked {PACKAGES}"),
        (True, "cargo +nightly doc --no-deps --workspace", f"cargo +nightly doc --no-deps {PACKAGES}"),
        (True, "cargo nextest run --workspace", f"cargo nextest run {PACKAGES}"),
        (True, "cargo bench --workspace", f"cargo bench {PACKAGES}"),
        (True, "cargo llvm-cov --workspace --html", f"cargo llvm-cov {PACKAGES} --html"),
        # A --config before the subcommand (flotilla's Clippy; #4836 generation d, defect 1).
        (True, "cargo --config 'profile.dev.package.\"*\".debug=0' clippy --workspace --all-targets --locked -- -D warnings",
         f"cargo --config 'profile.dev.package.\"*\".debug=0' clippy {PACKAGES} --all-targets --locked -- -D warnings"),
        (True, "cargo --config 'a=1' run --workspace", "cargo --config 'a=1' run --workspace"),
        (True, "cargo run --workspace", "cargo run --workspace"),
        (True, "echo --workspace", "echo --workspace"),
        (True, "cargo fmt --all -- --check", f"cargo fmt {PACKAGES} -- --check"),
        (True, "cargo fmt --check", f"cargo fmt {PACKAGES} --check"),
        (True, "cargo fmt", f"cargo fmt {PACKAGES}"),
        (True, "cargo fmt -p one -- --check", "cargo fmt -p one -- --check"),
        (True, "cargo fmt --package one", "cargo fmt --package one"),
        (True, "set -e\ncargo test --workspace\necho done", f"set -e\ncargo test {PACKAGES}\necho done"),
        (True, "taplo check -f Cargo.toml", "taplo check -f Cargo.toml"),
        (False, "taplo check -f Cargo.toml", "taplo check -f ../Cargo.toml"),
        (False, "tool -f ./Cargo.toml", "tool -f ../Cargo.toml"),
    ]
    # Behaviour: the step runs in the project's directory, so a root file (the lock, the toolchain
    # file, the Cargo and nextest configuration) named relative to it climbs back to the root;
    # longer paths that merely end in one, absolute paths, expressions and names inside a regular
    # expression or pattern (flotilla's cleat-environment filter) are left alone.
    # (cleat's toolchain check read a relative rust-toolchain.toml; #4791 trial triage, defect 1)
    W = "../"
    ROOT_FILE_CASES = [
        ("expected=$(sed -n 's/x/y/p' rust-toolchain.toml)", f"expected=$(sed -n 's/x/y/p' {W}rust-toolchain.toml)"),
        ("git diff --exit-code Cargo.lock", f"git diff --exit-code {W}Cargo.lock"),
        ('cat "./.cargo/config.toml"', f'cat "{W}.cargo/config.toml"'),
        ("cp .config/nextest.toml out", f"cp {W}.config/nextest.toml out"),
        ("cat ~/.cargo/config.toml", "cat ~/.cargo/config.toml"),
        ("cat ../rust-toolchain.toml sub/Cargo.lock", "cat ../rust-toolchain.toml sub/Cargo.lock"),
        ('cat "$GITHUB_WORKSPACE/rust-toolchain.toml"', 'cat "$GITHUB_WORKSPACE/rust-toolchain.toml"'),
        ("cat Cargo.lock.bak my-Cargo.lock", "cat Cargo.lock.bak my-Cargo.lock"),
        ("echo ${{ hashFiles('Cargo.lock') }}", "echo ${{ hashFiles('Cargo.lock') }}"),
        ("cat <rust-toolchain.toml >out", f"cat <{W}rust-toolchain.toml >out"),
        ("x\nsha256sum Cargo.lock|cut -c1-8", f"x\nsha256sum {W}Cargo.lock|cut -c1-8"),
        ("git diff --name-only | grep -qE '^(src/|rust-toolchain.toml|Cargo.lock)'",
         "git diff --name-only | grep -qE '^(src/|rust-toolchain.toml|Cargo.lock)'"),
        ("grep -q '^Cargo.lock$'", "grep -q '^Cargo.lock$'"),
    ]

    def test_run(self):
        for manifest, script, expected in self.CASES:
            with self.subTest(manifest=manifest, script=script):
                with tempfile.TemporaryDirectory() as directory:
                    tree = Path(directory)
                    (tree / "cleat").mkdir()
                    if manifest:
                        (tree / "cleat" / "Cargo.toml").write_text("")
                    self.assertEqual(Rewriter(tree, "cleat", PROJECTS, "github").run(script), expected)

    def test_root_files(self):
        rewriter = Rewriter(self.tree, "cleat", PROJECTS, "github")
        for script, expected in self.ROOT_FILE_CASES:
            with self.subTest(script=script):
                self.assertEqual(rewriter.run(script), expected)
        # From a deeper directory it climbs further; from one written as an expression or an
        # absolute path it names the forge's workspace.
        for directory, expected in (("cleat/tools/sub", "../../../"), ("./cleat/", "../"),
                                    ("${{ runner.temp }}/x", "${{ forgejo.workspace }}/"), ("/opt", "${{ forgejo.workspace }}/"),
                                    ("cleat/../x", "${{ forgejo.workspace }}/")):
            with self.subTest(directory=directory):
                self.assertEqual(Rewriter(self.tree, "cleat", PROJECTS, "forgejo").run("cat Cargo.lock", directory=directory),
                                 f"cat {expected}Cargo.lock")

    def test_root_file_in_own_checkout_job_names_the_workspaces(self):
        # Behaviour: in a job, the climb starts from the step's working directory, else the job's
        # (both mapped into the project); a root file named from the workspace is not then taken
        # for one of the project's own files by the workspace mapping that follows.
        job = self.job("cleat", """
            - uses: actions/checkout@v4
            - run: sed -n p rust-toolchain.toml
            - run: cat ${{ github.workspace }}/Cargo.lock
            - run: cat Cargo.lock
              working-directory: tools
            """, extra="defaults:\n  run:\n    working-directory: sub/dir\n")
        self.assertEqual([step["run"] for step in job["steps"][1:]],
                         ["sed -n p ../../../rust-toolchain.toml", "cat ${{ github.workspace }}/Cargo.lock", "cat ../../Cargo.lock"])


class TextTest(TreeCase):
    # Behaviour: every hashFiles argument anywhere in the workflow is mapped as a path.
    HASH_CASES = [
        ("${{ hashFiles('Cargo.lock', 'src/**') }}", "${{ hashFiles('Cargo.lock', 'cleat/src/**') }}"),
        ("k-${{ hashFiles('**/Cargo.toml') }}", "k-${{ hashFiles('cleat/**/Cargo.toml') }}"),
    ]
    # Behaviour: in a job that runs in its own checkout, `${{ github.workspace }}/` (and
    # forgejo's) gains the project directory unless it already names it; the bare workspace is
    # unchanged; in any other job the path is left as written.
    WORKSPACE_CASES = [
        ("${{ github.workspace }}/.tools/lib", "${{ github.workspace }}/cleat/.tools/lib"),
        ("${{forgejo.workspace}}/x", "${{forgejo.workspace}}/cleat/x"),
        ("${{ github.workspace }}/cleat/x", "${{ github.workspace }}/cleat/x"),
        ("${{ github.workspace }}/cleat-source", "${{ github.workspace }}/cleat/cleat-source"),
        ("${{ github.workspace }}", "${{ github.workspace }}"),
        ("${{ github.workspace }}/rust-toolchain.toml", "${{ github.workspace }}/rust-toolchain.toml"),
        ("${{ github.workspace }}/.cargo/config.toml", "${{ github.workspace }}/.cargo/config.toml"),
    ]

    def test_text(self):
        rewriter = Rewriter(self.tree, "cleat", PROJECTS, "github")
        for value, expected in self.HASH_CASES:
            with self.subTest(value=value):
                self.assertEqual(rewriter.text(value), expected)

    def test_workspace(self):
        rewriter = Rewriter(self.tree, "cleat", PROJECTS, "github")
        for value, expected in self.WORKSPACE_CASES:
            with self.subTest(value=value):
                self.assertEqual(rewriter.workspace(value, True), expected)
                self.assertEqual(rewriter.workspace(value, False), value)


class StepTest(TreeCase):
    def test_paths_filters(self):
        # Behaviour: push and pull_request `paths` and `paths-ignore` filters are mapped as paths.
        document = self.moved("cleat", """
            name: CI
            on:
              push:
                paths: ["src/**", "Cargo.lock"]
              pull_request:
                paths-ignore: ["docs/**"]
            jobs:
              j:
                runs-on: ubuntu-latest
                steps:
                  - run: true
            """)
        self.assertEqual(list(document["on"]["push"]["paths"]), ["cleat/src/**", "Cargo.lock"])
        self.assertEqual(list(document["on"]["pull_request"]["paths-ignore"]), ["cleat/docs/**"])

    def test_own_checkout_job_runs_in_its_project(self):
        # Behaviour: a job that checks out its own repository runs in the project's
        # directory (the workflow's or job's working-directory joined to it) and
        # Cargo writes to `<project>/target`, named from the workspace so that a
        # cargo run in any directory beneath writes there (binnacle's c_smoke runs
        # a nested cargo build in its crate's directory), keeping the job's other env.
        cases = [
            # job extra, workflow extra, expected working-directory
            ("", "", "cleat"),
            ("defaults:\n  run:\n    working-directory: sub\n", "", "cleat/sub"),
            ("", "defaults:\n  run:\n    working-directory: sub\n", "cleat/sub"),
            ("defaults:\n  run:\n    shell: bash\nenv:\n  A: b\n", "", "cleat"),
        ]
        for extra, workflow, directory in cases:
            with self.subTest(extra=extra, workflow=workflow):
                self.setUp()
                job = self.job("cleat", "- uses: actions/checkout@v4\n- run: cargo build\n", extra, workflow)
                self.assertEqual(job["defaults"]["run"]["working-directory"], directory)
                self.assertEqual(job["env"]["CARGO_TARGET_DIR"], target("cleat"))
                if "A: b" in extra:
                    self.assertEqual((job["env"]["A"], job["defaults"]["run"]["shell"]), ("b", "bash"))

    def test_step_paths_in_own_checkout_job(self):
        # Behaviour: in a job running in its sources, local actions, with.path (each
        # line), cache-dependency-path, files, with/step working-directory and
        # docker/build-push-action's context and file are mapped; a remote context is kept.
        job = self.job("cleat", """
            - uses: actions/checkout@v4
            - uses: ./.github/actions/setup
            - uses: actions/cache@v4
              with:
                path: |
                  ~/.cargo/registry
                  target
            - uses: actions/setup-python@v5
              with:
                cache-dependency-path: requirements.txt
            - uses: some/action@v1
              with:
                working-directory: .
                files: out/report.xml
            - run: make
              working-directory: tools
            - uses: docker/build-push-action@v6
              with:
                context: .
                file: docker/Dockerfile
            - uses: docker/build-push-action@v6
              with:
                context: https://github.com/x/y.git
            - uses: pnpm/action-setup@v4
              with:
                package_json_file: web/package.json
            - uses: peter-evans/create-pull-request@v7
              with:
                add-paths: crates/x/pin.txt
            """)
        steps = job["steps"]
        self.assertEqual(steps[1]["uses"], "./cleat/.github/actions/setup")
        self.assertEqual(steps[2]["with"]["path"], "~/.cargo/registry\ncleat/target\n")
        self.assertEqual(steps[3]["with"]["cache-dependency-path"], "cleat/requirements.txt")
        self.assertEqual((steps[4]["with"]["working-directory"], steps[4]["with"]["files"]), ("cleat", "cleat/out/report.xml"))
        self.assertEqual(steps[5]["working-directory"], "cleat/tools")
        self.assertEqual((steps[6]["with"]["context"], steps[6]["with"]["file"]), ("cleat", "cleat/docker/Dockerfile"))
        self.assertEqual(steps[7]["with"]["context"], "https://github.com/x/y.git")
        self.assertEqual(steps[8]["with"]["package_json_file"], "cleat/web/package.json")
        self.assertEqual(steps[9]["with"]["add-paths"], "cleat/crates/x/pin.txt")

    def test_paths_filter_globs(self):
        # Behaviour: dorny/paths-filter matches globs against repository paths, so each inline
        # filter's globs (negated, quoted, after a change type) gain the project prefix and filter
        # names and comments are kept; a filters file is mapped as a path. (binnacle's web filter)
        job = self.job("cleat", """
            - uses: actions/checkout@v4
            - uses: dorny/paths-filter@v3
              with:
                filters: |
                  web:
                    - "**"
                    - '!crates/cli/**'
                    - "!**/*.md"  # docs
                  added:
                    - added|modified: src/**
            - uses: dorny/paths-filter@v3
              with:
                filters: .github/filters.yml
            """)
        self.assertEqual(job["steps"][1]["with"]["filters"],
                         'web:\n  - "{cleat/**,Cargo.lock,Cargo.toml,rust-toolchain.toml,.cargo/**,.config/nextest.toml}"\n'
                         '  - \'!cleat/crates/cli/**\'\n  - "!cleat/**/*.md"  # docs\n'
                         "added:\n  - added|modified: cleat/src/**\n")
        self.assertEqual(job["steps"][2]["with"]["filters"], "cleat/.github/filters.yml")

    def test_rust_cache_saves_the_projects_target(self):
        # Behaviour: rust-cache's default workspace (`. -> target`) is the tree root's target/,
        # which no job writes; it is told the root workspace and the project's target, with or
        # without other inputs. A workflow naming its own workspaces stops the run.
        job = self.job("cleat", """
            - uses: actions/checkout@v4
            - uses: Swatinem/rust-cache@v2
            - uses: Swatinem/rust-cache@v2
              with:
                shared-key: clippy
            """)
        self.assertEqual(job["steps"][1]["with"]["workspaces"], ". -> cleat/target")
        self.assertEqual(dict(job["steps"][2]["with"]), {"shared-key": "clippy", "workspaces": ". -> cleat/target"})
        self.setUp()
        with self.assertRaises(SystemExit):
            self.job("cleat", "- uses: actions/checkout@v4\n- uses: Swatinem/rust-cache@v2\n  with:\n    workspaces: crates/x\n")

    def test_ungated_workflow_asks_cargo_for_the_projects_packages(self):
        # Behaviour: a workflow with no select job (dispatch, schedule, Forgejo) never names the
        # select job's output; a POSIX step asks Cargo for the project's packages as it runs, and a
        # gated workflow's step names the select job's output. (#4822 review, finding 1)
        ungated = self.job("cleat", """
            - uses: actions/checkout@v4
            - run: cargo test --workspace --locked
            - run: cargo fmt --all --check
              shell: sh
            """)
        packages = PROJECT_PACKAGES.format(project="cleat")
        self.assertEqual([step.get("run") for step in ungated["steps"][1:]],
                         [f"cargo test {packages} --locked", f"cargo fmt {packages} --check"])
        self.assertNotIn("needs.select", str(ungated))
        gated = self.moved("rigging", """
            on: pull_request
            jobs:
              j:
                runs-on: ubuntu-latest
                steps:
                  - uses: actions/checkout@v4
                  - run: cargo test --workspace
            """)["jobs"]["j"]
        self.assertEqual(gated["steps"][1]["run"], f"cargo test {PACKAGES}")

    def test_ungated_windows_step_over_the_whole_workspace_stops_the_run(self):
        # Behaviour: an ungated step in pwsh (named, or a Windows runner's default) cannot ask
        # Cargo through a POSIX substitution, so the run stops naming the workflow, to be fixed in its repository.
        for shell in ("  shell: pwsh\n", ""):
            runner = "windows-latest" if not shell else "ubuntu-latest"
            with self.subTest(shell=shell, runner=runner), tempfile.TemporaryDirectory() as directory:
                self.tree = Path(directory)
                for project in PROJECTS:
                    (self.tree / project).mkdir()
                text = (f"on: workflow_dispatch\njobs:\n  j:\n    runs-on: {runner}\n    steps:\n"
                        f"      - uses: actions/checkout@v4\n      - run: cargo clippy --workspace\n" + ("      " + shell if shell else ""))
                with self.assertRaisesRegex(SystemExit, r"cleat/\.github/workflows/ci\.yml: an ungated pwsh step"):
                    self.moved("cleat", text)

    def test_job_fetching_its_own_inputs_keeps_its_layout(self):
        # Behaviour: a job that does not check out its own sources (it downloads its
        # inputs) gets no working directory or target directory, and its step paths,
        # local action references and run scripts are unchanged.
        job = self.job("cleat", """
            - uses: actions/download-artifact@v4
              with:
                path: dist
            - run: cargo test --workspace
              working-directory: dist
            """)
        self.assertNotIn("defaults", job)
        self.assertNotIn("env", job)
        self.assertEqual(job["steps"][0]["with"]["path"], "dist")
        self.assertEqual(job["steps"][1]["working-directory"], "dist")
        self.assertEqual(job["steps"][1]["run"], "cargo test --workspace")

    def test_job_fetching_its_own_inputs_keeps_workspace_paths(self):
        # Behaviour (module docstring + Rewriter.job comment): a job that fetches its
        # inputs itself keeps its own layout, so `${{ github.workspace }}/dist`, where
        # its download step put `dist`, must still name that directory.
        job = self.job("cleat", """
            - uses: actions/download-artifact@v4
              with:
                path: dist
            - run: ls ${{ github.workspace }}/dist
            """)
        self.assertEqual(job["steps"][1]["run"], "ls ${{ github.workspace }}/dist")

    def test_own_checkout_by_repository_name(self):
        # Behaviour: a checkout naming the project's own repository checks out the
        # tree plainly (repository, ref and path removed; other inputs kept).
        job = self.job("cleat", """
            - uses: actions/checkout@v4
              with:
                repository: flotilla-org/cleat
                ref: main
                path: src
                fetch-depth: 0
            """)
        self.assertEqual(dict(job["steps"][0]["with"]), {"fetch-depth": 0})
        self.assertEqual(job["env"]["CARGO_TARGET_DIR"], target("cleat"))

    def test_sibling_checkout_dropped_and_relocated(self):
        # Behaviour: a checkout of another tree project is dropped (it is in the
        # tree); `$GITHUB_WORKSPACE/<its checkout path>` in run steps names its tree
        # directory; the sibling's directory joins the paths filter as an input.
        # A checkout of a repository outside the tree is kept.
        document = self.moved("rigging", """
            name: Tender
            on:
              pull_request:
                paths: ["ci/**"]
            jobs:
              j:
                runs-on: ubuntu-latest
                steps:
                  - uses: actions/checkout@v4
                  - uses: actions/checkout@v4
                    with:
                      repository: flotilla-org/cleat
                      ref: abc
                      path: cleat-source
                  - uses: actions/checkout@v4
                    with:
                      repository: other/thing
                      path: thing
                  - run: |
                      build.sh "$GITHUB_WORKSPACE/cleat-source" "${GITHUB_WORKSPACE}/cleat-source/x" "$GITHUB_WORKSPACE/cleat-sourced"
            """)
        steps = document["jobs"]["j"]["steps"]
        self.assertEqual([s.get("with", {}).get("repository") for s in steps if "uses" in s], [None, "other/thing"])
        self.assertEqual(steps[-1]["run"],
                         'build.sh "$GITHUB_WORKSPACE/cleat" "${GITHUB_WORKSPACE}/cleat/x" "$GITHUB_WORKSPACE/cleat-sourced"\n')
        self.assertEqual(list(document["on"]["pull_request"]["paths"]), ["rigging/ci/**", "cleat/**"])

    def test_sibling_checkout_relocated_through_workspace_expression(self):
        # Behaviour: the relocation of a dropped sibling checkout holds for the
        # `${{ github.workspace }}/<checkout path>` spelling too (listed in relocate()).
        job = self.job("rigging", """
            - uses: actions/checkout@v4
            - uses: actions/checkout@v4
              with:
                repository: flotilla-org/cleat
                path: cleat-source
            - run: build.sh ${{ github.workspace }}/cleat-source
            """)
        self.assertEqual(job["steps"][-1]["run"], "build.sh ${{ github.workspace }}/cleat")

    def test_tree_shaped_job_keeps_its_directories(self):
        # Behaviour: a job that checks its own repository out at `path: <project>`
        # beside sibling checkouts already has the tree's shape: the self-checkout
        # loses its path (the tree is checked out), siblings are dropped, and paths
        # already under the project directory are not prefixed again.
        job = self.job("wheelhouse", """
            - uses: actions/checkout@v4
              with:
                path: wheelhouse
            - uses: actions/checkout@v4
              with:
                repository: flotilla-org/cleat
                path: cleat
            - uses: actions/cache@v4
              with:
                path: wheelhouse/target
            - run: bash ../cleat/tools/prepare.sh
              working-directory: wheelhouse/native
            """, extra="defaults:\n  run:\n    working-directory: wheelhouse\n")
        self.assertEqual(len(job["steps"]), 3)
        self.assertNotIn("with", job["steps"][0])
        self.assertEqual(job["defaults"]["run"]["working-directory"], "wheelhouse")
        self.assertEqual(job["steps"][1]["with"]["path"], "wheelhouse/target")
        self.assertEqual(job["steps"][2]["working-directory"], "wheelhouse/native")
        self.assertEqual(job["steps"][2]["run"], "bash ../cleat/tools/prepare.sh")
        self.assertEqual(job["env"]["CARGO_TARGET_DIR"], target("wheelhouse"))

    TREE_SHAPED = """
        - uses: actions/checkout@v4
          with:
            path: wheelhouse
        - uses: ./wheelhouse/.github/actions/setup
        - run: ls ${{ github.workspace }}/wheelhouse/native
        """

    def test_tree_shaped_job_keeps_local_actions(self):
        # Behaviour: in a tree-shaped job `uses: ./<project>/...` already names the
        # tree's path and must not gain a second project prefix.
        job = self.job("wheelhouse", self.TREE_SHAPED, extra="defaults:\n  run:\n    working-directory: wheelhouse\n")
        self.assertEqual(job["steps"][1]["uses"], "./wheelhouse/.github/actions/setup")

    def test_tree_shaped_job_keeps_workspace_paths(self):
        # Behaviour: in a tree-shaped job `${{ github.workspace }}/<project>/...`
        # already names the tree's path and must not gain a second project prefix.
        job = self.job("wheelhouse", self.TREE_SHAPED, extra="defaults:\n  run:\n    working-directory: wheelhouse\n")
        self.assertEqual(job["steps"][2]["run"], "ls ${{ github.workspace }}/wheelhouse/native")

    def test_existing_cargo_target_dir_is_refused(self):
        # Behaviour: a workflow or job that already sets CARGO_TARGET_DIR would
        # conflict with the per-project target directory, so the move stops.
        for workflow, extra in (("env:\n  CARGO_TARGET_DIR: t\n", ""), ("", "env:\n  CARGO_TARGET_DIR: t\n")):
            with self.subTest(workflow=workflow, extra=extra):
                self.setUp()
                with self.assertRaises(SystemExit):
                    self.job("cleat", "- uses: actions/checkout@v4\n", extra, workflow)


class TargetDirTest(TreeCase):
    def test_forgejo_names_its_workspace(self):
        # Behaviour: a Forgejo workflow's target directory names Forgejo's workspace context.
        document = self.moved("cleat", """
            on: push
            jobs:
              j:
                runs-on: docker
                steps:
                  - uses: actions/checkout@v4
            """, forge=".forgejo")
        self.assertEqual(document["jobs"]["j"]["env"]["CARGO_TARGET_DIR"], target("cleat", "forgejo"))


class ConcurrencyTest(TreeCase):
    def test_groups_gain_the_project_prefix(self):
        # Behaviour: workflow- and job-level concurrency groups, as a string or a mapping's
        # group, gain `<project>-`, so two projects that both used `ci-${{ github.ref }}` no
        # longer cancel each other; other keys are kept and flotilla's groups are unchanged.
        # (binnacle, fearnought and jackstay CI cancelled each other; #4791 governor comment)
        text = """
            on: push
            concurrency:
              group: ci-${{ github.ref }}
              cancel-in-progress: true
            jobs:
              j:
                runs-on: ubuntu-latest
                concurrency: deploy
                steps: [{run: "true"}]
            """
        for project, workflow, job in (("cleat", "cleat-ci-${{ github.ref }}", "cleat-deploy"),
                                       ("jackstay", "jackstay-ci-${{ github.ref }}", "jackstay-deploy"),
                                       ("flotilla", "ci-${{ github.ref }}", "deploy")):
            with self.subTest(project=project):
                self.setUp()
                document = self.moved(project, text)
                self.assertEqual(dict(document["concurrency"]), {"group": workflow, "cancel-in-progress": True})
                self.assertEqual(document["jobs"]["j"]["concurrency"], job)

    def test_group_already_named_for_the_project_is_kept(self):
        # Behaviour: a group that already starts with the project's name (porthole's
        # `porthole-fleet-...`) is unique to it and is not prefixed again.
        document = self.moved("jackstay", """
            on: push
            concurrency:
              group: jackstay-fleet-${{ github.ref }}
            jobs:
              j:
                runs-on: ubuntu-latest
                concurrency: jackstay
                steps: [{run: "true"}]
            """)
        self.assertEqual((document["concurrency"]["group"], document["jobs"]["j"]["concurrency"]),
                         ("jackstay-fleet-${{ github.ref }}", "jackstay"))


class NamesTest(TreeCase):
    def test_names_prefixed_for_other_projects(self):
        # Behaviour: other projects' workflow and job names gain `<project>: `
        # (an unnamed job is named by its id); a reusable-workflow job is not named;
        # flotilla's names are unchanged.
        text = """
            name: CI
            on: workflow_dispatch
            jobs:
              named:
                name: Build
                runs-on: ubuntu-latest
                steps: [{run: "true"}]
              unnamed:
                runs-on: ubuntu-latest
                steps: [{run: "true"}]
              reuse:
                uses: ./.github/workflows/other.yml
            """
        document = self.moved("cleat", text)
        self.assertEqual(document["name"], "cleat: CI")
        self.assertEqual(document["jobs"]["named"]["name"], "cleat: Build")
        self.assertEqual(document["jobs"]["unnamed"]["name"], "cleat: unnamed")
        self.assertNotIn("name", document["jobs"]["reuse"])
        document = self.moved("flotilla", text)
        self.assertEqual((document["name"], document["jobs"]["named"]["name"]), ("CI", "Build"))
        self.assertNotIn("name", document["jobs"]["unnamed"])


    def test_reusable_workflow_call_follows_the_move(self):
        # Behaviour: a job calling a reusable workflow of its own project
        # (`uses: ./.github/workflows/<name>`) names that workflow's moved file,
        # as the paths filters do; otherwise it would call a missing (or flotilla's) file.
        self.write("cleat/.github/workflows/build.yml", "on: workflow_call\njobs:\n  b:\n    runs-on: x\n    steps: [{run: 'true'}]\n")
        document = self.moved("cleat", "on: workflow_dispatch\njobs:\n  reuse:\n    uses: ./.github/workflows/build.yml\n")
        self.assertEqual(document["jobs"]["reuse"]["uses"], "./.github/workflows/cleat-build.yml")
        self.assertTrue((self.tree / ".github/workflows/cleat-build.yml").exists())


class GateTest(TreeCase):
    # Behaviour: is_ci — workflows run by pushes, pull requests or merge groups are
    # gated; review bots, scheduled and manual workflows are not.
    IS_CI = [
        ("on: push", "ci.yml", True),
        ("on: [pull_request, workflow_dispatch]", "ci.yml", True),
        ("on:\n  merge_group:\n", "ci.yml", True),
        ("on:\n  schedule:\n    - cron: '0 0 * * *'\n", "ci.yml", False),
        ("on: workflow_dispatch", "ci.yml", False),
        ("on: pull_request", "claude-code-review.yml", False),
        ("on: push", "claude.yml", False),
    ]

    def test_is_ci(self):
        for trigger, name, expected in self.IS_CI:
            with self.subTest(trigger=trigger, name=name):
                self.assertEqual(is_ci(workflows.yaml().load(trigger + "\njobs: {}\n"), name), expected)

    # Behaviour: every job of a gated workflow needs `select` (prepended to its own
    # needs, str or list) and runs only when the project is selected; an existing
    # condition is kept beside the gate (its `${{ }}` unwrapped).
    JOBS = [
        # job attributes, expected needs, expected if
        ("", "select", GATE),
        ("needs: build\n", ["select", "build"], GATE),
        ("needs: [a, b]\n", ["select", "a", "b"], GATE),
        ("if: github.event_name == 'push'\n", "select", f"{GATE} && (github.event_name == 'push')"),
        ("needs: a\nif: ${{ always() }}\n", ["select", "a"], f"{GATE} && (always())"),
    ]

    def test_gating(self):
        for attributes, needs, condition in self.JOBS:
            with self.subTest(attributes=attributes):
                self.setUp()
                document = self.moved("cleat", "on: pull_request\njobs:\n  j:\n    runs-on: x\n"
                                      + textwrap.indent(attributes, "    ") + "    steps: [{run: 'true'}]\n")
                job = document["jobs"]["j"]
                self.assertEqual(job["needs"] if isinstance(job["needs"], str) else list(job["needs"]), needs)
                self.assertEqual(job["if"], condition)

    def test_select_job(self):
        # Behaviour: a gated workflow's first job is `select`: it checks out two
        # commits, runs the project's selection from the tree root and outputs
        # `selected` and `packages` from its `gate` step.
        for project, name in (("cleat", "cleat: select"), ("flotilla", "Select")):
            with self.subTest(project=project):
                self.setUp()
                document = self.moved(project, "on: push\njobs:\n  j:\n    runs-on: x\n    steps: [{run: 'true'}]\n")
                self.assertEqual(list(document["jobs"]), ["select", "j"])
                select = document["jobs"]["select"]
                self.assertEqual(select["name"], name)
                self.assertNotIn("needs", select)
                self.assertEqual(select["defaults"]["run"]["working-directory"], ".")
                self.assertEqual(select["steps"][0]["with"]["fetch-depth"], 2)
                gate = select["steps"][1]
                self.assertEqual(gate["id"], "gate")
                self.assertEqual(gate["run"].split()[-1], project)
                self.assertEqual(dict(select["outputs"]), {"selected": "${{ steps.gate.outputs.selected }}",
                                                          "packages": "${{ steps.gate.outputs.packages }}"})

    def test_ungated(self):
        # Behaviour: a non-CI workflow and any Forgejo workflow get no select job and no gate.
        for name, forge, trigger in (("nightly.yml", ".github", "schedule: [{cron: '0 0 * * *'}]"),
                                     ("ci.yml", ".forgejo", "push: {}")):
            with self.subTest(name=name, forge=forge):
                self.setUp()
                document = self.moved("cleat", f"on:\n  {trigger}\njobs:\n  j:\n    runs-on: x\n    steps: [{{run: 'true'}}]\n",
                                      name=name, forge=forge)
                self.assertEqual(list(document["jobs"]), ["j"])
                self.assertFalse({"needs", "if"} & set(document["jobs"]["j"]))


class MoveTest(TreeCase):
    WORKFLOW = "on: workflow_dispatch\njobs:\n  j:\n    runs-on: x\n    steps: [{run: 'true'}]\n"

    def test_destinations(self):
        # Behaviour: flotilla's workflows keep their names, others' gain `<p>-`;
        # GitHub and Forgejo workflows stay on their forge; the sources and their
        # emptied directories are removed; a project's PR template moves to the root.
        # Only flotilla's claude-code-review.yml is kept.
        self.write("flotilla/.github/workflows/ci.yml", self.WORKFLOW)
        self.write("flotilla/.github/workflows/claude-code-review.yml", self.WORKFLOW)
        self.write("cleat/.github/workflows/ci.yaml", self.WORKFLOW)
        self.write("cleat/.github/workflows/claude-code-review.yml", self.WORKFLOW)
        self.write("cleat/.github/workflows/notes.txt", "")
        self.write("cleat/.github/PULL_REQUEST_TEMPLATE.md", "template")
        self.write("rigging/.forgejo/workflows/ci.yml", self.WORKFLOW)
        move(self.tree, PROJECTS)
        found = sorted(p.relative_to(self.tree).as_posix() for p in self.tree.rglob("*") if p.is_file())
        self.assertEqual(found, [
            ".forgejo/workflows/rigging-ci.yml",
            ".github/PULL_REQUEST_TEMPLATE.md",
            ".github/workflows/ci.yml",
            ".github/workflows/claude-code-review.yml",
            ".github/workflows/cleat-ci.yaml",
            "cleat/.github/workflows/notes.txt",
        ])
        self.assertFalse((self.tree / "rigging" / ".forgejo").exists())

    def test_existing_destination_is_refused(self):
        # Behaviour: a move never overwrites a workflow already at the root.
        self.write("cleat/.github/workflows/ci.yml", self.WORKFLOW)
        self.write(".github/workflows/cleat-ci.yml", "existing")
        with self.assertRaises(SystemExit):
            move(self.tree, PROJECTS)


if __name__ == "__main__":
    unittest.main()
