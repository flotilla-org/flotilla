"""Fold the per-project Cargo workspaces of the merged tree into one root workspace.

Each project directory starts as its own workspace: a root manifest with
`[workspace]`, `[workspace.package]`, `[workspace.dependencies]`,
`[workspace.lints]` and profiles, plus member manifests that inherit from it.
`fold` turns that into one workspace at the tree root:

- the root `[workspace.dependencies]` holds versions only (decision 1): every
  registry dependency becomes `{ workspace = true }` with the crate's own
  features, `optional` and `default-features`; in-tree crates are path entries;
- every git dependency on a project in the tree becomes that in-tree path;
- inherited `[package]` fields and `[lints]` become literal values per crate,
  from the crate's own project table, so each crate keeps its meaning;
- the projects' members, excludes and profiles are unioned at the root, and the
  per-project workspace sections and lock files are removed.

A requirement that cannot share the root entry (another semver-incompatible
major, an exotic requirement, or a different renamed package) stays inline in
its crate and is reported.
"""

from __future__ import annotations

import copy
import json
import os
import re
import subprocess
from dataclasses import dataclass, field
from pathlib import Path

import tomlkit
from tomlkit.items import InlineTable, Table

DEPENDENCY_TABLES = ("dependencies", "dev-dependencies", "build-dependencies")
# Keys an inheriting member may set beside `workspace = true`.
MEMBER_KEYS = {"features", "optional", "default-features", "public"}
# Keys of a plain registry requirement that the root table can hold.
REGISTRY_KEYS = {"version", "features", "optional", "default-features", "default_features", "package", "public"}


# ---------------------------------------------------------------------------
# Version requirements


@dataclass(frozen=True, order=True)
class Requirement:
    """A single caret-or-exact requirement: "1.2", "^1.2.3" or "=0.49.2"."""

    exact: bool
    parts: tuple[int, ...]
    text: str = field(compare=False)

    @property
    def compatibility(self) -> tuple[int, ...]:
        """The semver-compatible range this requirement falls in, as Cargo reads it."""
        padded = self.parts + (0,) * (3 - len(self.parts))
        if padded[0] > 0 or len(self.parts) == 1:
            return (padded[0],)
        if padded[1] > 0 or len(self.parts) == 2:
            return (0, padded[1])
        return (0, 0, padded[2])

    @property
    def floor(self) -> tuple[int, int, int]:
        return tuple(self.parts + (0,) * (3 - len(self.parts)))


REQUIREMENT = re.compile(r"^\s*(\^|=)?\s*(\d+)(?:\.(\d+))?(?:\.(\d+))?\s*$")


def parse_requirement(text: str) -> Requirement | None:
    """Parse a caret, bare or exact requirement. Anything else is None."""
    match = REQUIREMENT.match(text)
    if not match:
        return None
    parts = tuple(int(part) for part in match.groups()[1:] if part is not None)
    return Requirement(match.group(1) == "=", parts, text.strip())


def root_requirement(texts: list[str]) -> str | None:
    """The one requirement every given requirement can share, or None.

    All must be caret/bare or exact and semver-compatible. The result is the
    highest floor, which a newest-compatible lock satisfies anyway; an exact
    pin wins when it is the only one and no floor exceeds it.
    """
    parsed = [parse_requirement(text) for text in texts]
    if any(requirement is None for requirement in parsed):
        return None if len(set(texts)) > 1 else texts[0]
    if len({requirement.compatibility for requirement in parsed}) != 1:
        return None
    exact = {requirement.floor for requirement in parsed if requirement.exact}
    floor = max(parsed, key=lambda requirement: (requirement.floor, len(requirement.parts)))
    if not exact:
        return floor.text.lstrip("^").strip()
    if len(exact) > 1 or max(requirement.floor for requirement in parsed) > next(iter(exact)):
        return None
    return next(requirement.text for requirement in parsed if requirement.exact)


# ---------------------------------------------------------------------------
# Dependency specifications


def plain(value):
    """A tomlkit value as plain Python data."""
    return value.unwrap() if hasattr(value, "unwrap") else value


def normalise(spec) -> dict:
    spec = plain(spec)
    if isinstance(spec, str):
        return {"version": spec}
    spec = dict(spec)
    if "default_features" in spec:
        spec["default-features"] = spec.pop("default_features")
    return spec


def inherit(member: dict, base: dict, project: Path) -> dict:
    """Cargo's reading of `{ workspace = true, ... }` against a project table entry."""
    resolved = {key: value for key, value in base.items() if key not in ("features", "default-features", "optional")}
    if "path" in resolved:
        resolved["path"] = str((project / resolved["path"]).resolve())
    features = list(base.get("features", []))
    features += [feature for feature in member.get("features", []) if feature not in features]
    if features:
        resolved["features"] = features
    # A member can re-enable defaults the table disabled; it cannot disable
    # defaults the table left on (Cargo ignores that, or refuses it in 2024).
    if base.get("default-features", True) is False and member.get("default-features") is not True:
        resolved["default-features"] = False
    if member.get("optional"):
        resolved["optional"] = True
    if "public" in member:
        resolved["public"] = member["public"]
    return resolved


@dataclass
class Use:
    """One dependency declaration, resolved, before it is rewritten."""

    manifest: Path
    table: tuple[str, ...]  # e.g. ("dependencies",) or ("target", "cfg(unix)", "dev-dependencies")
    key: str
    spec: dict  # resolved; a path is absolute

    @property
    def package(self) -> str:
        return self.spec.get("package", self.key)

    @property
    def defaults(self) -> bool:
        return self.spec.get("default-features", True) is not False


@dataclass
class Project:
    name: str
    directory: Path
    manifest: dict  # the project's root Cargo.toml, as plain data
    members: list[Path]  # member manifest paths, from cargo metadata


@dataclass
class Fold:
    """The result of folding: what the root manifest needs and what stayed inline."""

    dependencies: dict[str, dict]
    inline: list[str]
    members: list[str]
    exclude: list[str]
    profiles: dict


def git_repository(url: str) -> str | None:
    """`owner/name` of a GitHub git URL."""
    match = re.match(r"^(?:https://|ssh://git@|git@)github\.com[/:]([^/]+/[^/]+?)(?:\.git)?/?$", url)
    return match.group(1).lower() if match else None


class Folder:
    def __init__(self, tree: Path, projects: list[Project], repositories: dict[str, str]):
        """`repositories` maps `owner/name` to the project directory name in the tree."""
        self.tree = tree.resolve()
        self.projects = projects
        self.repositories = {key.lower(): value for key, value in repositories.items()}
        self.packages = self._index_packages()

    def _index_packages(self) -> dict[str, Path]:
        """Package name -> its directory, across every project in the tree."""
        packages = {}
        for project in self.projects:
            for manifest in project.members:
                name = tomlkit.parse(manifest.read_text())["package"]["name"]
                if name in packages and packages[name] != manifest.parent:
                    raise SystemExit(f"package {name} appears twice: {packages[name]} and {manifest.parent}")
                packages[name] = manifest.parent
        return packages

    # -- reading -----------------------------------------------------------

    def resolve(self, project: Project, key: str, spec) -> dict:
        spec = normalise(spec)
        table = project.manifest.get("workspace", {}).get("dependencies", {})
        if spec.get("workspace"):
            if key not in table:
                raise SystemExit(f"{project.name}: {key} inherits from a workspace table without it")
            spec = inherit(spec, normalise(table[key]), project.directory)
        elif "path" in spec:
            spec["path"] = None  # rebased by the caller, which knows the manifest
        return spec

    def uses(self) -> list[Use]:
        found = []
        for project in self.projects:
            for manifest in project.members:
                document = tomlkit.parse(manifest.read_text())
                for path, table in dependency_tables(document):
                    for key, raw in table.items():
                        spec = self.resolve(project, key, raw)
                        if spec.get("path", 1) is None:
                            spec["path"] = str((manifest.parent / normalise(raw)["path"]).resolve())
                        found.append(Use(manifest, path, key, self.localise(spec)))
        return found

    def localise(self, spec: dict) -> dict:
        """Turn a git dependency on a project in the tree into its in-tree path."""
        if "git" not in spec:
            return spec
        repository = git_repository(spec["git"])
        if repository not in self.repositories:
            return spec
        package = spec.get("package")
        name = package or None
        local = {key: value for key, value in spec.items() if key not in ("git", "branch", "rev", "tag", "version")}
        local["path"] = None
        local["_git_package"] = name
        return local

    # -- planning ----------------------------------------------------------

    def plan(self, uses: list[Use]) -> tuple[dict[str, dict], dict[int, dict], list[str]]:
        """Decide the root table, and how each use is written.

        Returns (root table, rewritten spec per use index, report lines).
        """
        for use in uses:
            if use.spec.get("path", 1) is None:
                name = use.spec.pop("_git_package") or use.key
                if name not in self.packages:
                    raise SystemExit(f"{use.manifest}: git dependency {use.key} names no package in the tree")
                use.spec["path"] = str(self.packages[name])
            use.spec.pop("_git_package", None)

        groups: dict[str, list[int]] = {}
        for index, use in enumerate(uses):
            groups.setdefault(use.key, []).append(index)

        root: dict[str, dict] = {}
        written: dict[int, dict] = {}
        report: list[str] = []
        for key in sorted(groups):
            indices = groups[key]
            shareable = [i for i in indices if self.shareable(uses[i])]
            chosen = self.choose(key, [uses[i] for i in shareable])
            entry = None
            sharing = []
            if chosen is not None:
                entry, sharing = chosen
                sharing = [shareable[i] for i in sharing]
                root[key] = entry
            for index in indices:
                use = uses[index]
                if index in sharing:
                    written[index] = self.member_spec(use, entry)
                else:
                    written[index] = self.inline_spec(use)
                    if self.shareable(use) and "path" not in use.spec:
                        report.append(
                            f"{use.manifest.relative_to(self.tree)}: {key} = {use.spec.get('version')!r} "
                            f"stays inline (root has {entry.get('version') if entry else None!r})"
                        )
        return root, written, report

    def shareable(self, use: Use) -> bool:
        spec = use.spec
        if "path" in spec:
            return Path(spec["path"]).is_relative_to(self.tree) and set(spec) <= REGISTRY_KEYS | {"path"}
        return "version" in spec and set(spec) <= REGISTRY_KEYS

    def choose(self, key: str, uses: list[Use]) -> tuple[dict, list[int]] | None:
        """The root entry for `key`, and which of `uses` share it."""
        if not uses:
            return None
        # Group by what the entry names: a path, or a (package, compatibility) pair.
        buckets: dict[tuple, list[int]] = {}
        for index, use in enumerate(uses):
            if "path" in use.spec:
                bucket = ("path", use.spec["path"], use.spec.get("package"))
            else:
                requirement = parse_requirement(use.spec["version"])
                compatibility = requirement.compatibility if requirement else use.spec["version"]
                bucket = ("registry", use.spec.get("package"), compatibility)
            buckets.setdefault(bucket, []).append(index)

        def weight(item):
            bucket, members = item
            newest = max((parse_requirement(uses[i].spec.get("version", "0")) or Requirement(False, (0,), "0")).floor
                         for i in members)
            return (len(members), newest)

        bucket, members = max(buckets.items(), key=weight)
        entry: dict = {}
        if bucket[0] == "path":
            entry["path"] = Path(bucket[1]).relative_to(self.tree).as_posix()
        else:
            version = root_requirement([uses[i].spec["version"] for i in members])
            if version is None:
                # Not one shareable requirement: keep the most common text, if any.
                texts = [uses[i].spec["version"] for i in members]
                common = max(set(texts), key=texts.count)
                members = [i for i in members if uses[i].spec["version"] == common]
                version = common
            entry["version"] = version
        if bucket[0] == "path" and bucket[2] or bucket[0] == "registry" and bucket[1]:
            entry["package"] = bucket[2] if bucket[0] == "path" else bucket[1]
        if any(not uses[i].defaults for i in members):
            entry["default-features"] = False
        return entry, members

    def member_spec(self, use: Use, entry: dict) -> dict:
        spec: dict = {"workspace": True}
        if use.spec.get("features"):
            spec["features"] = list(use.spec["features"])
        if entry.get("default-features") is False and use.defaults:
            spec["default-features"] = True
        if use.spec.get("optional"):
            spec["optional"] = True
        if "public" in use.spec:
            spec["public"] = use.spec["public"]
        return spec

    def inline_spec(self, use: Use) -> dict:
        spec = dict(use.spec)
        if "path" in spec:
            spec["path"] = Path(os.path.relpath(spec["path"], use.manifest.parent)).as_posix()
        return spec

    # -- writing -----------------------------------------------------------

    def rewrite_members(self, uses: list[Use], written: dict[int, dict]) -> None:
        by_manifest: dict[Path, list[int]] = {}
        for index, use in enumerate(uses):
            by_manifest.setdefault(use.manifest, []).append(index)
        project_of = {manifest: project for project in self.projects for manifest in project.members}
        for manifest, indices in by_manifest.items():
            document = tomlkit.parse(manifest.read_text())
            for index in indices:
                use = uses[index]
                table = document
                for part in use.table:
                    table = table[part]
                replace_dependency(table, use.key, written[index])
            inline_package_fields(document, project_of[manifest], manifest)
            manifest.write_text(tomlkit.dumps(document))
        for manifest, project in project_of.items():
            if manifest not in by_manifest:
                document = tomlkit.parse(manifest.read_text())
                inline_package_fields(document, project, manifest)
                manifest.write_text(tomlkit.dumps(document))

    def fold(self) -> Fold:
        uses = self.uses()
        root, written, report = self.plan(uses)
        self.rewrite_members(uses, written)
        members, exclude, profiles = [], [], {}
        for project in self.projects:
            workspace = project.manifest.get("workspace", {})
            prefix = project.directory.relative_to(self.tree).as_posix()
            if "package" in project.manifest:
                members.append(prefix)
            members += [f"{prefix}/{member}" for member in workspace.get("members", [])]
            exclude += [f"{prefix}/{path}" for path in workspace.get("exclude", [])]
            merge_profiles(profiles, project.manifest.get("profile", {}), project.name)
            strip_workspace(project)
        return Fold(root, report, members, exclude, profiles)


def dependency_tables(document):
    """Yield (path, table) for every dependency table in a manifest."""
    for name in DEPENDENCY_TABLES:
        if name in document:
            yield (name,), document[name]
    for target, tables in document.get("target", {}).items():
        for name in DEPENDENCY_TABLES:
            if name in tables:
                yield ("target", target, name), tables[name]


def replace_dependency(table, key: str, spec: dict) -> None:
    value = inline_table(spec)
    existing = table[key]
    if isinstance(existing, Table) and not isinstance(existing, InlineTable):
        # `[dependencies.key]` or a dotted `key.workspace = true`: replace in place.
        existing.clear()
        for name, item in value.items():
            existing[name] = item
        return
    table[key] = value


def inline_table(spec: dict) -> InlineTable:
    order = ["workspace", "package", "version", "path", "git", "branch", "tag", "rev", "registry",
             "default-features", "features", "optional", "public"]
    value = tomlkit.inline_table()
    for key in sorted(spec, key=lambda k: order.index(k) if k in order else len(order)):
        value[key] = spec[key]
    return value


PATH_FIELDS = {"readme", "license-file"}


def inline_package_fields(document, project: Project, manifest: Path) -> None:
    """Replace `field.workspace = true` with the project's value, and inline lints."""
    workspace = project.manifest.get("workspace", {})
    package_table = workspace.get("package", {})
    package = document.get("package")
    if package is not None:
        for key in list(package.keys()):
            value = plain(package[key])
            if isinstance(value, dict) and value.get("workspace") is True:
                if key not in package_table:
                    raise SystemExit(f"{manifest}: {key} inherits from a workspace without it")
                literal = package_table[key]
                if key in PATH_FIELDS and isinstance(literal, str):
                    literal = Path(os.path.relpath(project.directory / literal, manifest.parent)).as_posix()
                package[key] = literal
    lints = document.get("lints")
    if lints is not None and plain(lints).get("workspace") is True:
        if "lints" not in workspace:
            raise SystemExit(f"{manifest}: [lints] inherits from a workspace without lints")
        replacement = tomlkit.parse(tomlkit.dumps({"lints": workspace["lints"]}))["lints"]
        document["lints"] = replacement


def merge_profiles(into: dict, profiles: dict, project: str) -> None:
    def merge(target, source, path):
        for key, value in source.items():
            if isinstance(value, dict):
                merge(target.setdefault(key, {}), value, path + (key,))
            elif key in target and target[key] != value:
                raise SystemExit(f"profile conflict at {'.'.join(path + (key,))}: {target[key]!r} vs {value!r} ({project})")
            else:
                target[key] = value

    merge(into, copy.deepcopy(profiles), ("profile",))


def strip_workspace(project: Project) -> None:
    """Remove a project's own workspace: its lock, and its virtual manifest or workspace sections."""
    manifest = project.directory / "Cargo.toml"
    lock = project.directory / "Cargo.lock"
    if lock.exists():
        lock.unlink()
    if "package" not in project.manifest:
        manifest.unlink()
        return
    document = tomlkit.parse(manifest.read_text())
    for section in ("workspace", "profile", "patch", "replace"):
        if section in document:
            del document[section]
    manifest.write_text(tomlkit.dumps(document))


def root_manifest(fold: Fold, resolver: str = "3") -> str:
    document = tomlkit.document()
    document.add(tomlkit.comment("The one workspace of the merged tree, written by ci/monorepo/stage1."))
    document.add(tomlkit.comment("Versions live here; each crate keeps its own features (decision 1 of #4791)."))
    workspace = tomlkit.table()
    workspace["resolver"] = resolver
    members = tomlkit.array()
    members.multiline(True)
    for member in sorted(set(fold.members)):
        members.append(member)
    workspace["members"] = members
    if fold.exclude:
        exclude = tomlkit.array()
        exclude.multiline(True)
        for path in sorted(set(fold.exclude)):
            exclude.append(path)
        workspace["exclude"] = exclude
    dependencies = tomlkit.table()
    for key in sorted(fold.dependencies):
        entry = fold.dependencies[key]
        dependencies[key] = entry["version"] if set(entry) == {"version"} else inline_table(entry)
    workspace["dependencies"] = dependencies
    document["workspace"] = workspace
    if fold.profiles:
        document["profile"] = fold.profiles
    return tomlkit.dumps(document)


def load_projects(tree: Path, names: list[str]) -> list[Project]:
    """Read each Rust project of the tree while it is still its own workspace."""
    projects = []
    for name in names:
        directory = (tree / name).resolve()
        manifest_path = directory / "Cargo.toml"
        if not manifest_path.exists():
            continue
        metadata = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--no-deps", "--format-version", "1", "--manifest-path", str(manifest_path)],
            text=True))
        members = {p["id"]: Path(p["manifest_path"]).resolve() for p in metadata["packages"]}
        member_paths = sorted(members[i] for i in metadata["workspace_members"])
        projects.append(Project(name, directory, plain(tomlkit.parse(manifest_path.read_text())), member_paths))
    return projects


def declarations(metadata: dict, tree: Path) -> dict[str, list[tuple]]:
    """Each package's dependency declarations, in a form two layouts can compare.

    Source kind is reduced to `tree` (a path or a git dependency on a tree
    project), `registry` or the git URL; requirements to their compatibility.
    """
    result = {}
    for package in metadata["packages"]:
        rows = []
        for dependency in package["dependencies"]:
            source = dependency.get("source") or ""
            if dependency.get("path") or (source.startswith("git+") and _in_tree(source)):
                kind_of_source = "tree"
                requirement = None
            elif source.startswith("registry+"):
                kind_of_source = "registry"
                parsed = [parse_requirement(part) for part in dependency["req"].split(",")]
                requirement = tuple(p.compatibility if p else None for p in parsed)
            else:
                kind_of_source = source
                requirement = dependency["req"]
            rows.append((dependency["name"], dependency.get("rename"), dependency.get("kind"), dependency.get("target"),
                         dependency["optional"], dependency["uses_default_features"],
                         tuple(sorted(set(dependency["features"]))), kind_of_source, requirement))
        result[package["name"]] = sorted(rows, key=repr)
    return result


TREE_REPOSITORIES: set[str] = set()


def _in_tree(source: str) -> bool:
    url = source[len("git+"):].split("?")[0].split("#")[0]
    return git_repository(url) in TREE_REPOSITORIES
