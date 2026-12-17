"""Move every project's workflows to the tree root, where GitHub and Forgejo read them.

Each workflow keeps its jobs and steps. The rewrite is mechanical:

- the file becomes `.github/workflows/<project>-<name>` (flotilla keeps its
  names), and the workflow and job names gain a `<project>:` prefix;
- run steps start in the project's directory (`defaults.run.working-directory`),
  and Cargo writes to `<project>/target` (`CARGO_TARGET_DIR` names it from the
  workspace, so a nested `cargo` run in a crate's directory writes there too),
  so every `target/...` path a project names still holds;
- repository-relative paths outside run steps (`paths:` filters, `hashFiles`,
  path-valued action inputs, local actions, `github.workspace`) gain the project
  prefix, except the lock, the toolchain file and the Cargo and nextest
  configuration, which live at the root;
- a run step that names one of those root files by a relative path climbs back
  to the root (`../rust-toolchain.toml`), since the step runs in the project's
  directory;
- a concurrency group gains a `<project>-` prefix, so two projects' workflows
  that used the same group name no longer cancel each other;
- a checkout of another project of the tree is dropped (it is in the tree), and
  a checkout of the workflow's own project into its directory checks out the tree;
- `cargo ... --workspace` and `cargo fmt [--all]` name the project's packages;
- on GitHub, a `select` job runs `ci/affected/selection.py --gate`, and every
  other job runs only when the project is selected (always, outside pull
  requests); `select` also supplies the package list.

Eleven projects carried the same claude-code-review.yml; only flotilla's
(the shared reviewer) is kept.
"""

from __future__ import annotations

import io
import re
from pathlib import Path

from ruamel.yaml import YAML
from ruamel.yaml.comments import CommentedMap, CommentedSeq
from ruamel.yaml.scalarstring import LiteralScalarString

OWN = "flotilla"
SHARED_ROOT = {"Cargo.lock", "rust-toolchain.toml", ".cargo/config.toml", ".config/nextest.toml"}
PACKAGES = "${{ needs.select.outputs.packages }}"
# An ungated workflow has no select job: its step asks Cargo for the project's packages when it runs.
PROJECT_PACKAGES = '$(python3 "$GITHUB_WORKSPACE/flotilla/ci/affected/selection.py" --all --project {project})'
POSIX_SHELLS = {"bash", "sh"}
# A toolchain override or a `--config` may stand between `cargo` and its subcommand
# (flotilla's Clippy runs `cargo --config '...' clippy --workspace`).
CARGO = r"\bcargo(?:\s+(?:\+\S+|--config\s+\S+))*"
# Action inputs that name repository-relative paths (one per line).
PATH_INPUTS = ("path", "cache-dependency-path", "files", "package_json_file", "add-paths")
# The root inputs every project reads (selection.py's), which a project's own `**` covered
# in its repository: a paths-filter `**` still matches them in the tree.
ROOT_INPUTS = ("Cargo.lock", "Cargo.toml", "rust-toolchain.toml", ".cargo/**", ".config/nextest.toml")
# A root file named by a relative path in a run script, as a whole shell word (an argument, a
# quoted string, a redirection or an assignment's value). Inside a longer path, a regular
# expression (`^(a|Cargo.lock)`) or a pattern it is a name, not a path, and is left alone.
ROOT_FILE = re.compile(r"(?:(?<=^)|(?<=[\s=<>\"']))(?:\./)?(" + "|".join(re.escape(name) for name in sorted(SHARED_ROOT))
                       + r")(?=$|[\s\"';)&|>])", re.MULTILINE)


def yaml() -> YAML:
    loader = YAML()
    loader.preserve_quotes = True
    loader.width = 4096
    loader.indent(mapping=2, sequence=4, offset=2)
    return loader


class Rewriter:
    def __init__(self, tree: Path, project: str, projects: list[str], forge: str):
        self.tree = tree
        self.project = project
        self.projects = set(projects)
        self.forge = forge  # "github" or "forgejo"
        self.repositories = {f"flotilla-org/{name}" for name in projects} | {"rjwittams/katzensteg"}
        self.relocated: dict[str, str] = {}  # checkout path -> tree directory
        self.reads: set[str] = set()  # other tree projects this workflow checked out
        # In a job that checked its own repository out into a directory named
        # like the project (beside sibling checkouts), paths are already the tree's.
        self.tree_shaped = False
        self.gated = True
        self.workflow = project
        self.document_shell = None
        self.job_shell = None
        self.job_directory = None

    # -- paths ---------------------------------------------------------------

    def path(self, value: str) -> str:
        """A repository-relative path, as the tree names it."""
        negate = value.startswith("!")
        raw = value[1:] if negate else value
        if not raw or raw.startswith(("/", "~", "${{", "$")) or "://" in raw:
            return value
        stripped = raw[2:] if raw.startswith("./") else raw
        if self.tree_shaped and (stripped == self.project or stripped.startswith(self.project + "/")):
            return value
        workflow = re.fullmatch(r"\.(github|forgejo)/workflows/([^/]+)", stripped)
        if workflow:
            name = workflow.group(2)
            mapped = f".{workflow.group(1)}/workflows/" + (name if self.project == OWN or "*" in name else f"{self.project}-{name}")
            return ("!" if negate else "") + mapped
        if stripped in SHARED_ROOT or (stripped == "Cargo.toml" and not (self.tree / self.project / "Cargo.toml").exists()):
            mapped = stripped
        else:
            mapped = f"{self.project}/{stripped}"
        return ("!" if negate else "") + mapped

    def path_lines(self, value: str) -> str:
        lines = value.split("\n")
        mapped = [self.path(line.strip()) if line.strip() else line for line in lines]
        # Keep each line's indentation.
        out = [line[: len(line) - len(line.lstrip())] + m if line.strip() else line for line, m in zip(lines, mapped)]
        result = "\n".join(out)
        return LiteralScalarString(result) if isinstance(value, LiteralScalarString) else result

    def text(self, text: str) -> str:
        """Expressions inside any string: hashFiles arguments name tree paths."""
        def hash_files(match):
            arguments = re.findall(r"'([^']*)'", match.group(1))
            return "hashFiles(" + ", ".join(f"'{self.path(argument)}'" for argument in arguments) + ")"

        return re.sub(r"hashFiles\(([^)]*)\)", hash_files, text)

    def workspace(self, text: str, mapping: bool) -> str:
        """`${{ github.workspace }}/x`: a dropped sibling checkout's path names its tree
        directory; in a job that runs in its own checkout, other paths gain the project's."""
        text = self.relocate(text)
        if not mapping:
            return text
        keep = sorted({*self.relocated.values(), self.project, *SHARED_ROOT}, key=len, reverse=True)
        guard = "".join(rf"(?!{re.escape(name)}(?![\w.-]))" for name in keep)
        for context in ("github", "forgejo"):
            text = re.sub(r"(\$\{\{\s*" + context + r"\.workspace\s*\}\}/)" + guard, r"\g<1>" + self.project + "/", text)
        return text

    def strings(self, node, rewrite) -> None:
        """Apply `rewrite` to every string value beneath `node`, keeping block scalars."""
        items = node.items() if isinstance(node, dict) else enumerate(node) if isinstance(node, list) else ()
        for key, value in list(items):
            if isinstance(value, str):
                new = rewrite(str(value))
                if new != str(value):
                    node[key] = type(value)(new) if isinstance(value, LiteralScalarString) else new
            else:
                self.strings(value, rewrite)

    def packages(self, shell: str) -> str:
        """The project's packages: the select job's in a gated workflow, else asked of Cargo as the step runs."""
        if self.gated:
            return PACKAGES
        if shell in POSIX_SHELLS:
            return PROJECT_PACKAGES.format(project=self.project)
        raise SystemExit(f"{self.workflow}: an ungated {shell} step runs cargo over the whole workspace; "
                         "in its repository, run it in bash or name the project's packages")

    def run(self, script: str, shell: str = "bash", directory: str | None = None) -> str:
        """Cargo invocations name the project's packages instead of the whole workspace."""
        def line(text: str) -> str:
            if not re.search(r"\bcargo\b", text):
                return text
            text = re.sub("(" + CARGO + r"\s+(?:build|check|clippy|test|doc|nextest\s+run|llvm-cov|bench)\b[^\n]*?)\s--workspace\b",
                          lambda match: match.group(1) + " " + self.packages(shell), text)
            fmt = re.search(CARGO + r"\s+fmt\b", text)
            if fmt:
                rest = text[fmt.end():]
                if " -p " not in rest and "--package" not in rest:
                    rest = re.sub(r"\s--all\b", "", rest, count=1)
                    text = text[: fmt.end()] + " " + self.packages(shell) + rest
            return text

        result = "\n".join(line(part) for part in script.split("\n"))
        result = self.root_files(result, directory or self.project)
        if not (self.tree / self.project / "Cargo.toml").exists():
            # The project's workspace manifest is now the root's.
            result = re.sub(r"(-[fe]\s+)(\./)?Cargo\.toml\b", r"\1../Cargo.toml", result)
        return type(script)(result) if isinstance(script, LiteralScalarString) else result

    def root_files(self, script: str, directory: str) -> str:
        """A root file the script names relative to its directory: the step now runs in
        `directory` beneath the project's, so the name climbs back to the root (a relative path
        reads the same in every shell, quoting and OS). From a directory written as an expression
        or an absolute path the name is the workspace's. Expressions are left alone."""
        parts_of = [part for part in str(directory).split("/") if part not in ("", ".")]
        if str(directory).startswith(("${{", "/", "~", "$")) or ".." in parts_of:
            workspace = "${{ " + self.forge + ".workspace }}/"
        else:
            workspace = "../" * len(parts_of)
        parts = re.split(r"(\$\{\{.*?\}\})", script)
        return "".join(part if index % 2 else ROOT_FILE.sub(lambda match: workspace + match.group(1), part)
                       for index, part in enumerate(parts))

    def filters(self, value: str) -> str:
        """dorny/paths-filter's `filters`: inline YAML whose list items are repository-relative
        globs (optionally after a change type, `added|modified: glob`), or a path to such a file."""
        if "\n" not in value.strip() and ":" not in value:
            return self.path_lines(value)

        def item(match):
            quote, glob = match.group(3), match.group(4)
            if glob.strip() == "**":
                # Everything in the repository, the lock and toolchain included: in the tree
                # those are root files, so one brace glob names the project's files and them
                # (one pattern, since `predicate-quantifier: every` ANDs a filter's patterns).
                mapped = "{" + ",".join((f"{self.project}/**", *ROOT_INPUTS)) + "}"
            else:
                mapped = self.path(glob)
            return match.group(1) + quote + mapped + quote + match.group(5)

        result = re.sub(r"(?m)^(\s*-\s+((?:[a-z]+\|?)+:\s+)?)(['\"]?)([^'\"\n#]+?)\3(\s*(?:#.*)?)$", item, value)
        return LiteralScalarString(result) if isinstance(value, LiteralScalarString) else result

    def concurrency(self, node) -> None:
        """Give the `concurrency` of a workflow or job beneath `node` a project prefix,
        unless its group already starts with the project's name."""
        if self.project == OWN or "concurrency" not in node:
            return
        value = node["concurrency"]
        if isinstance(value, dict):
            if "group" in value and not str(value["group"]).startswith(self.project):
                value["group"] = f"{self.project}-{value['group']}"
        elif not str(value).startswith(self.project):
            node["concurrency"] = f"{self.project}-{value}"

    # -- structure -----------------------------------------------------------

    def rewrite(self, document: CommentedMap, gated: bool) -> CommentedMap:
        if self.project != OWN and "name" in document:
            document["name"] = f"{self.project}: {document['name']}"
        triggers = document.get("on") if "on" in document else document.get(True)
        if isinstance(triggers, dict):
            for trigger in triggers.values():
                if isinstance(trigger, dict):
                    for key in ("paths", "paths-ignore"):
                        if key in trigger:
                            trigger[key] = CommentedSeq([self.path(p) for p in trigger[key]])
        if "CARGO_TARGET_DIR" in (document.get("env") or {}):
            raise SystemExit(f"{self.project}: workflow already sets CARGO_TARGET_DIR")
        self.workflow_directory = ((document.get("defaults") or {}).get("run") or {}).get("working-directory")
        self.document_shell = ((document.get("defaults") or {}).get("run") or {}).get("shell")
        self.gated = gated
        self.concurrency(document)
        jobs = document["jobs"]
        mapped = False
        for job_id, job in list(jobs.items()):
            self.job(job_id, job, gated)
            mapped = mapped or (self.mapping and not self.tree_shaped)
        for key in ("env", "defaults"):
            if key in document:
                self.strings(document[key], lambda text: self.workspace(text, mapped))
        if self.reads and isinstance(triggers, dict):
            # A sibling the workflow checked out is an input like its own sources.
            for trigger in triggers.values():
                if isinstance(trigger, dict) and "paths" in trigger:
                    for name in sorted(self.reads):
                        trigger["paths"].append(f"{name}/**")
        if gated:
            self.add_select(document)
        return document

    def relocate(self, text: str) -> str:
        """`$GITHUB_WORKSPACE/<checkout path>` of a dropped sibling checkout names its tree directory."""
        for path, name in self.relocated.items():
            for prefix in ("$GITHUB_WORKSPACE/", "${GITHUB_WORKSPACE}/", "${{ github.workspace }}/"):
                text = re.sub(re.escape(prefix + path) + r"(?![\w.-])", prefix + name, text)
        return text

    def join(self, directory) -> str:
        if self.tree_shaped and directory is not None and (directory == self.project or str(directory).startswith(self.project + "/")):
            return directory
        if directory is None or directory in (".", "./"):
            return self.project
        if str(directory).startswith(("${{", "/", "~")):
            return directory
        return f"{self.project}/{directory}"

    def job(self, job_id: str, job: CommentedMap, gated: bool) -> None:
        # Only a job that checks out its own sources runs in them; a job that
        # fetches its inputs itself (a candidate build) keeps its own layout.
        self.mapping = any(self.own_checkout(step) for step in job.get("steps", []))
        # GitHub's default shell: bash, or pwsh on a Windows runner.
        self.job_shell = (((job.get("defaults") or {}).get("run") or {}).get("shell") or self.document_shell
                          or ("pwsh" if "windows" in str(job.get("runs-on", "")).lower() else "bash"))
        self.tree_shaped = any(
            re.search(r"(^|/)actions/checkout@", str(step.get("uses", ""))) and not (step.get("with") or {}).get("repository")
            and str((step.get("with") or {}).get("path", "")).strip("/") == self.project
            for step in job.get("steps", []))
        if self.project != OWN and "uses" not in job:
            if "name" in job:
                job["name"] = f"{self.project}: {job['name']}"
            else:
                job.insert(0, "name", f"{self.project}: {job_id}")
        if self.mapping and "steps" in job:
            position = list(job.keys()).index("steps")
            run_defaults = ((job.get("defaults") or {}).get("run") or {})
            directory = self.join(run_defaults.get("working-directory", self.workflow_directory))
            self.job_directory = directory
            if "defaults" in job:
                job["defaults"].setdefault("run", CommentedMap())["working-directory"] = directory
            else:
                job.insert(position, "defaults", CommentedMap([("run", CommentedMap([("working-directory", directory)]))]))
                position += 1
            if "env" not in job:
                job.insert(position, "env", CommentedMap())
            if "CARGO_TARGET_DIR" in job["env"]:
                raise SystemExit(f"{self.project}: job {job_id} already sets CARGO_TARGET_DIR")
            job["env"]["CARGO_TARGET_DIR"] = "${{ " + self.forge + ".workspace }}/" + self.project + "/target"
            job["env"].yaml_add_eol_comment("<project>/target, from any directory (#4791)", "CARGO_TARGET_DIR")
        self.concurrency(job)
        steps = job.get("steps", [])
        kept = CommentedSeq()
        for step in steps:
            if self.step(step):
                kept.append(step)
        if "steps" in job:
            job["steps"] = kept
        self.strings(job, lambda text: self.workspace(text, self.mapping and not self.tree_shaped))
        if str(job.get("uses", "")).startswith("./"):
            # A reusable workflow of this project follows it to the root under its new name.
            job["uses"] = "./" + self.path(job["uses"][2:])
        if gated:
            needs = job.get("needs")
            position = list(job.keys()).index("name") + 1 if "name" in job else 0
            if needs is None:
                job.insert(position, "needs", "select")
            elif isinstance(needs, str):
                job["needs"] = CommentedSeq(["select", needs])
            else:
                needs.insert(0, "select")
            condition = job.get("if")
            gate = "needs.select.outputs.selected == 'true'"
            if condition is None:
                job.insert(list(job.keys()).index("needs") + 1, "if", gate)
            else:
                inner = str(condition).strip()
                if inner.startswith("${{") and inner.endswith("}}"):
                    inner = inner[3:-2].strip()
                job["if"] = f"{gate} && ({inner})"

    def own_checkout(self, step) -> bool:
        if not re.search(r"(^|/)actions/checkout@", str(step.get("uses", ""))):
            return False
        repository = str((step.get("with") or {}).get("repository", "")).lower()
        return not repository or repository.split("/")[-1] == self.project

    def step(self, step: CommentedMap) -> bool:
        """Rewrite one step in place; False drops it."""
        uses = str(step.get("uses", ""))
        with_ = step.get("with") or {}
        if re.search(r"(^|/)actions/checkout@", uses):
            repository = str(with_.get("repository", "")).lower()
            if repository and repository.split("/")[-1] == self.project and repository in self.repositories:
                # Its own repository by name: the tree, checked out plainly.
                for key in ("repository", "ref", "path"):
                    with_.pop(key, None)
                if not with_:
                    del step["with"]
                return True
            if repository and repository in self.repositories:
                name = repository.split("/")[1]
                path = str(with_.get("path", "")).strip("/")
                if path and path != name:
                    # Checked out beside the workflow's own sources: point the
                    # workflow at the tree's directory instead.
                    self.relocated[path] = name
                if name != self.project:
                    self.reads.add(name)
                return False  # already in the tree, at its own directory
            if not repository and with_.get("path") == self.project:
                del with_["path"]
                if not with_:
                    del step["with"]
            return True
        if not self.mapping:
            return True
        if uses.startswith("./"):
            step["uses"] = "./" + self.join(uses[2:])
        if "working-directory" in step:
            step["working-directory"] = self.join(step["working-directory"])
        if isinstance(with_, dict):
            for key in (*PATH_INPUTS, "working-directory"):
                if key in with_ and isinstance(with_[key], str):
                    value = with_[key]
                    with_[key] = self.join(value) if key == "working-directory" else self.path_lines(value)
            if re.search(r"(^|/)Swatinem/rust-cache@", uses):
                # rust-cache saves the target of each workspace it is given, `. -> target` by
                # default: the tree root's target/, which no job writes. The one workspace is
                # the root, and the project's target is CARGO_TARGET_DIR, <project>/target.
                if "workspaces" in with_:
                    raise SystemExit(f"{self.workflow}: rust-cache names its own workspaces; "
                                     "map them to the root workspace and the project's target by hand")
                if "with" not in step:
                    step["with"] = CommentedMap()
                    with_ = step["with"]
                # First, so a comment after the step's last input stays where it was.
                with_.insert(0, "workspaces", f". -> {self.project}/target")
            if re.search(r"(^|/)dorny/paths-filter@", uses) and isinstance(with_.get("filters"), str):
                with_["filters"] = self.filters(with_["filters"])
            if re.search(r"(^|/)docker/build-push-action@", uses):
                # Both are paths from the workspace root, not the run directory.
                if "context" in with_ and not str(with_["context"]).startswith(("http", "git@")):
                    with_["context"] = self.join(with_["context"])
                if "file" in with_:
                    with_["file"] = self.path_lines(with_["file"])
        if "run" in step:
            shell = str(step.get("shell") or self.job_shell).split()[0]
            step["run"] = self.run(step["run"], shell, step.get("working-directory", self.job_directory))
        return True

    def add_select(self, document: CommentedMap) -> None:
        select = CommentedMap()
        select["name"] = f"{self.project}: select" if self.project != OWN else "Select"
        select["runs-on"] = "ubuntu-latest"
        select["outputs"] = CommentedMap(
            [("selected", "${{ steps.gate.outputs.selected }}"), ("packages", "${{ steps.gate.outputs.packages }}")])
        select["defaults"] = CommentedMap([("run", CommentedMap([("working-directory", ".")]))])
        checkout = CommentedMap([("uses", "actions/checkout@v4"), ("with", CommentedMap([("fetch-depth", 2)]))])
        gate = CommentedMap()
        gate["id"] = "gate"
        gate["env"] = CommentedMap([("EVENT", "${{ github.event_name }}")])
        gate["run"] = f"bash flotilla/ci/affected/select-project.sh {self.project}"
        select["steps"] = CommentedSeq([checkout, gate])
        jobs = document["jobs"]
        items = list(jobs.items())
        jobs.clear()
        jobs["select"] = select
        for key, value in items:
            jobs[key] = value


def move(tree: Path, projects: list[str]) -> None:
    """Move every workflow to the root."""
    loader = yaml()
    for project in projects:
        for forge, directory in (("github", ".github"), ("forgejo", ".forgejo")):
            source_dir = tree / project / directory / "workflows"
            if not source_dir.is_dir():
                continue
            for source in sorted(source_dir.iterdir()):
                if source.suffix not in (".yml", ".yaml"):
                    continue
                if source.name == "claude-code-review.yml" and project != OWN:
                    source.unlink()
                    continue
                name = source.name if project == OWN else f"{project}-{source.name}"
                destination = tree / directory / "workflows" / name
                if destination.exists():
                    raise SystemExit(f"{destination} exists")
                rewriter = Rewriter(tree, project, projects, forge)
                rewriter.workflow = str(source.relative_to(tree))
                document = loader.load(rewriter.text(source.read_text()))
                gated = forge == "github" and is_ci(document, source.name)
                rewriter.rewrite(document, gated)
                buffer = io.StringIO()
                loader.dump(document, buffer)
                text = buffer.getvalue()
                if gated:
                    # A blank line between the added select job and the first original job.
                    text = re.sub(r"(\n  select:\n(?:    .*\n|\n)*?)(  \S)", r"\1\n\2", text, count=1)
                destination.parent.mkdir(parents=True, exist_ok=True)
                destination.write_text(text)
                source.unlink()
            remove_empty(source_dir)
        # GitHub reads a pull request template only from the root's .github/.
        template = tree / project / ".github" / "PULL_REQUEST_TEMPLATE.md"
        if template.exists():
            (tree / ".github").mkdir(exist_ok=True)
            template.rename(tree / ".github" / "PULL_REQUEST_TEMPLATE.md")
        remove_empty(tree / project / ".github")
        remove_empty(tree / project / ".forgejo")


def is_ci(document, name: str) -> bool:
    """A workflow that pull requests or pushes run: gate it on the project's selection.

    Review bots and scheduled or manual workflows have no project scope.
    """
    if name in ("claude-code-review.yml", "claude.yml"):
        return False
    triggers = document.get("on") if "on" in document else document.get(True)
    keys = set(triggers) if isinstance(triggers, dict) else {triggers} if isinstance(triggers, str) else set(triggers or [])
    return bool(keys & {"pull_request", "push", "merge_group"})


def remove_empty(directory: Path) -> None:
    if directory.is_dir() and not any(directory.iterdir()):
        directory.rmdir()
