#!/usr/bin/env python3
"""Print the Cargo test selection for newline-delimited changed files.

The output is `all` (the whole workspace), `none` (no Rust test input
changed), or `-p name ...` (the affected packages and their dependents).

The workspace is either this repository alone or the monorepo tree (#4791),
whose top-level directories are projects (flotilla/, cleat/, ...) sharing one
Cargo workspace at the root. Changed paths are relative to the workspace root.
In the tree, `--project NAME` narrows the selection to that project's packages
(`all` becomes their explicit list), and `--gate NAME` prints whether that
project's CI jobs run at all, for the per-project workflows.
"""
import argparse
import json
import re
from collections import namedtuple
from pathlib import Path, PurePosixPath
import subprocess


# Inputs that every package's build or test run depends on. Each selects all.
#  - Cargo.lock and every Cargo.toml (by name, below): dependency resolution,
#    and the build-graph guard, which run.sh runs when all are selected.
#  - ci/build-graph/: that guard.
#  - rust-toolchain.toml and ci/toolchain/: the compiler the Test job installs
#    and asserts.
#  - .cargo/: Cargo configuration, including the test environment.
#  - .config/nextest.toml: the test runner's configuration.
#  - ci/affected/: this selector and the runner.
#  - .github/workflows/ci.yml: the workflow that defines the Test job.
# clippy.toml and rustfmt.toml are not here: no build or test reads them, and
# their own jobs run on every pull request.
WORKSPACE_FILES = {"Cargo.lock", "rust-toolchain.toml", ".config/nextest.toml", ".github/workflows/ci.yml"}
WORKSPACE_PREFIXES = (".cargo/", "ci/affected/", "ci/toolchain/", "ci/build-graph/")
# The project whose CI this selector and its toolchain action belong to. In the
# tree its ci/ paths are beneath its directory, while the lock, the toolchain,
# the Cargo and nextest configuration and the workflows stay at the root.
OWN_PROJECT = "flotilla"
OWN_FILES = ("ci/affected/", "ci/toolchain/", "ci/build-graph/")

# Non-Cargo reads between projects of the tree (#4791): wheelhouse's native
# build compiles against cleat's and jackstay's C ABIs and binnacle's sources,
# katzensteg builds cleat and jackstay, and flotilla's launch contract
# (ci/cleat-environment) and rigging's Tender-over-SSH proof build the tree's
# cleat. A selected source selects its reader.
NON_RUST_READS = {
    "wheelhouse": ("cleat", "jackstay", "binnacle"),
    "katzensteg": ("cleat", "jackstay"),
    "flotilla": ("cleat",),
    "rigging": ("cleat",),
}

# Repository files that a library reads on the tests' behalf, so no literal in
# workspace code names them. Each maps to the dependency whose dependents read
# it. hegeltest loads the nearest hegel.toml above the test's working directory
# (its package) to resolve the profile (test case count, seed) of every Hegel
# property test. Names are relative to each project's root, and a project's
# file selects only that project's dependents.
LIBRARY_READS = {"hegel.toml": "hegeltest"}

# Documentation selects no project's jobs: Markdown, and images under a docs/
# directory. A file beneath a source, test or fixture directory (templates that
# include_str! compiles in, a Markdown renderer's fixtures) or one that workspace
# code reads stays an input. The build and test workflows rely on this gate, not
# paths-ignore: a path glob cannot tell a fixture from documentation.
DOC_SUFFIXES = (".md", ".markdown")
DOC_ASSET_SUFFIXES = (".png", ".svg", ".jpg", ".jpeg", ".gif", ".webp")
SOURCE_DIRECTORIES = {"src", "tests", "benches", "examples", "fixtures", "testdata"}

# On a pull request, a project's macOS jobs run only for macOS-relevant changes
# that reach the project (through the gate's Cargo graph, reads and workflow
# ownership), or with the ci:macos (or ci:full) label. Every other event, main
# and staging pushes included, runs them all. Workspace-wide inputs and workflow
# files always count. Elsewhere a file counts when it is:
#  - Swift, Objective-C, C or C++, Zig, CMake, an Xcode project, a property list
#    or entitlements, a build script (build.rs, build.zig) or a crate manifest;
#  - beneath a mac-, macos-, darwin-, apple- or osx-named directory, or Rust
#    named after one (live_macos.rs, macos_bundle.rs);
#  - Rust whose added or removed lines name Apple targets or frameworks;
#  - or listed in MACOS_PATHS for the project, for its macOS job's own inputs.
# A project in MACOS_NARROW uses only its MACOS_PATHS and the Rust content rule:
# flotilla's macOS job runs just the daemon's peer-identity tests.
MACOS_SUFFIXES = (".swift", ".m", ".mm", ".h", ".hh", ".hpp", ".c", ".cc", ".cpp", ".zig", ".cmake",
                  ".plist", ".entitlements")
MACOS_NAMES = {"build.rs", "build.zig", "build.zig.zon", "CMakeLists.txt", "Cargo.toml"}
MACOS_NAMED = re.compile(r"(?:^|[_.-])(?:mac|macos|darwin|apple|osx)(?:[_.-]|$)", re.IGNORECASE)
MACOS_CONTENT = re.compile(r'target_os\s*=\s*"(?:macos|ios)"|target_vendor\s*=\s*"apple"|kind\s*=\s*"framework"'
                           r"|\bobjc2?(?:_[a-z]+)?::|\bcore_foundation|\bcore_graphics|std::os::darwin")
MACOS_PATHS = {
    "flotilla": re.compile(r"^(?:flotilla/)?(?:crates/flotilla-daemon/src/server/caller|crates/flotilla-transport/"
                           r"|crates/[^/]+/Cargo\.toml$|ci/platform-tests/)"),
    "cleat": re.compile(r"^cleat/crates/cleat/(?:src/(?:platform/|[a-z_]*transfer[a-z_]*\.rs$|child_observation\.rs$)"
                        r"|tests/(?:fd_transfer|transfer_state|child_observation|transfer|lifecycle)\.rs$)"),
    "jackstay": re.compile(r"^jackstay/(?:tools/|scripts/smoke-viewer\.sh$)"),
    "luchs": re.compile(r"^luchs/(?:native/|scripts/(?:build|test)-helper\.sh$)"),
    "wheelhouse": re.compile(r"^(?:wheelhouse/(?:native/|ci/run-ui-diagnostics\.py$|ci/check-prism\.sh$"
                             r"|tools/prism-overview/|crates/wheelhouse-(?:ffi|core)/src/overview(?:\.rs$|/))"
                             r"|prism/crates/|cleat/tools/prepare-ghostty-vt\.sh$)"),
}
MACOS_NARROW = {"flotilla"}

Reads = namedtuple("Reads", ["edges", "files"])
Reads.__doc__ = """Cargo-invisible inputs found in workspace sources.

edges: (dependency package id, reader package id) for one package reading
another package's sources or fixtures.
files: repository-relative path outside every package -> reader package ids.
A path may name a directory, which covers every file beneath it.
"""

LITERAL = re.compile(r'"([^"\\\n]*)"')
BARE = re.compile(r"[\w.][\w.+-]*(?:/[\w.+-]+)*/?")
# A path computed from the manifest directory's grandparent is the workspace
# root, e.g. Path::new(env!("CARGO_MANIFEST_DIR")).parent().and_then(Path::parent).
GRANDPARENT = re.compile(r"CARGO_MANIFEST_DIR[^;]*?\.parent\(\)[^;]*?(?:\.parent\(\)|Path::parent)")


def project_roots(metadata):
    """Each workspace member's project root: the repository root, or its top-level tree directory.

    A member at the workspace root or beneath its `crates/` is this repository's
    own layout, a single project at the root. Otherwise every member belongs to
    the top-level directory it is in. Members outside the root map to None.
    """
    root = Path(metadata["workspace_root"]).resolve()
    members = set(metadata["workspace_members"])
    directories = {p["id"]: Path(p["manifest_path"]).parent.resolve() for p in metadata["packages"] if p["id"] in members}
    single = any(d == root or d.is_relative_to(root / "crates") for d in directories.values())
    roots = {}
    for key, directory in directories.items():
        if not directory.is_relative_to(root):
            roots[key] = None
        elif single or directory == root:
            roots[key] = root
        else:
            roots[key] = root / directory.relative_to(root).parts[0]
    return roots


def scan_reads(metadata):
    """Find the Cargo-invisible files each workspace package reads.

    Recognised reads, all from Rust string literals (#[path], include macros
    including concat prefixes, and runtime reads):
      - "../..." relative to the source file or the package directory;
      - "/..." or "{}/..." joined to CARGO_MANIFEST_DIR by concat! or format!;
      - "crates/..." relative to the workspace root;
      - in a file that names CARGO_MANIFEST_DIR, "<crate directory>/..."
        relative to crates/, as from a manifest directory's parent;
      - in a file that computes the workspace root (a relative literal that
        resolves to it, or the manifest directory's grandparent), and in the
        root package (whose manifest directory is the root), bare literals
        that name an existing repository path, e.g. root.join("project.yaml").
    A read of Rust source outside every package (#[path] or include!) is
    scanned too, as part of its reader. Targets that do not exist still map
    by their nearest existing directory. False positives only add coverage.
    "The workspace root" above is the reader's project root (project_roots).
    This is a literal audit, not Rust evaluation: a path assembled from
    nonliteral fragments needs a LIBRARY_READS entry or a literal anchor.
    """
    root = Path(metadata["workspace_root"]).resolve()
    members = set(metadata["workspace_members"])
    packages = {p["id"]: p for p in metadata["packages"] if p["id"] in members}
    directories = {Path(p["manifest_path"]).parent.resolve(): key for key, p in packages.items()}
    # Selection falls back to all for external members; do not traverse trees
    # outside the checkout while computing reads for that fallback.
    if any(not directory.is_relative_to(root) for directory in directories):
        return Reads(set(), {})
    bases = project_roots(metadata)
    # Each project's root package (whose manifest directory is the project root) and its sources.
    root_packages = {bases[key]: key for directory, key in directories.items() if directory == bases[key]}
    root_sources = {base: {Path(t["src_path"]).resolve() for t in packages[key].get("targets", [])}
                    for base, key in root_packages.items()}
    crate_names = {}
    for directory, key in directories.items():
        if directory.parent == bases[key] / "crates":
            crate_names.setdefault(bases[key], set()).add(directory.name)
    edges, files = set(), {}

    def owner_of(target):
        owners = [(path, key) for path, key in directories.items() if path not in root_packages and target.is_relative_to(path)]
        if owners:
            return max(owners, key=lambda item: len(item[0].parts))[1]
        for base, key in root_packages.items():
            if target.is_relative_to(base / "src") or target in root_sources[base]:
                return key
        return None

    for directory, reader in directories.items():
        base = bases[reader]
        # The root package's sources are src/ and its explicit targets; walking
        # the project again would attribute every crate's reads to it.
        if directory == base:
            queue = sorted(set((base / "src").rglob("*.rs"))
                           | {s for s in root_sources[base] if not s.is_relative_to(base / "src")})
        else:
            queue = sorted(directory.rglob("*.rs"))
        seen = set(queue)
        while queue:
            source = queue.pop()
            if not source.is_file():
                continue
            text = source.read_text(errors="replace")
            literals = LITERAL.findall(text)
            anchored = "CARGO_MANIFEST_DIR" in text
            candidates = []
            for literal in literals:
                if literal.startswith("../"):
                    candidates += [source.parent / literal, directory / literal]
                elif anchored and literal.startswith(("/", "{}/")):
                    # concat!(env!("CARGO_MANIFEST_DIR"), "/...") or
                    # format!("{}/...", env!("CARGO_MANIFEST_DIR")).
                    candidates.append(directory / literal.split("/", 1)[1])
                elif literal.startswith("crates/"):
                    candidates.append(base / literal)
                elif anchored and literal.split("/", 1)[0] in crate_names.get(base, ()) and "/" in literal:
                    candidates.append(base / "crates" / literal)
            resolved = [Path(*_normalise(candidate)) for candidate in candidates]
            root_anchor = (directory == base and anchored) or base in resolved or bool(GRANDPARENT.search(text))
            if root_anchor:
                for literal in literals:
                    if BARE.fullmatch(literal) and not literal.startswith("../") and (base / literal).exists():
                        resolved.append(Path(*_normalise(base / literal)))
            for target in resolved:
                if not target.is_relative_to(root) or target in (root, base):
                    continue
                owner = owner_of(target)
                if owner is not None:
                    if owner != reader:
                        edges.add((owner, reader))
                    continue
                existing = target
                while not existing.exists():
                    existing = existing.parent
                if existing in (root, base, base / "crates"):
                    continue
                files.setdefault(existing.relative_to(root).as_posix(), set()).add(reader)
                if existing.suffix == ".rs" and existing not in seen:
                    seen.add(existing)
                    queue.append(existing)
    return Reads(edges, files)


def library_reads(file, library_readers, bases):
    """The packages a library reads `file` for: dependents of that library in the file's project."""
    readers = set()
    for name, library in LIBRARY_READS.items():
        for reader in library_readers.get(library, ()):
            base = bases.get(reader)
            if base is not None and file == (name if base == "." else f"{base}/{name}"):
                readers.add(reader)
    return readers


def restrict(selection, metadata, project):
    """Narrow a selection to one tree project's packages; `all` becomes their explicit list."""
    if selection == "none":
        return selection
    root = Path(metadata["workspace_root"]).resolve()
    bases = project_roots(metadata)
    names = {p["id"]: p["name"] for p in metadata["packages"]}
    own = sorted(names[key] for key, base in bases.items() if base == root / project)
    if selection != "all":
        chosen = selection.split()[1::2]
        own = [name for name in own if name in chosen]
    return " ".join(f"-p {name}" for name in own) if own else "none"


def gate(metadata, changed, project, reads=Reads(set(), {}), projects=None):
    """Whether a tree project's jobs run for these changed files, and its packages.

    `changed` is None for an event that is not a pull request (a main push, a
    merge group or a manual run): every project runs. Otherwise a project runs
    when a workspace-wide input changed, a file under its directory changed, a
    changed package or repository file reaches one of its packages through
    Cargo's graph or a read, a project it reads outside Cargo (NON_RUST_READS)
    runs for a source change, or one of its own workflows changed. A workflow
    change runs only its owner: it changes no project's inputs.
    """
    root = Path(metadata["workspace_root"]).resolve()
    members = set(metadata["workspace_members"])
    bases = project_roots(metadata)
    names = {p["id"]: p["name"] for p in metadata["packages"]}
    project_of = {key: (base.relative_to(root).parts or (".",))[0] for key, base in bases.items() if base is not None}
    packages = " ".join(f"-p {name}" for name in sorted(names[k] for k, p in project_of.items() if p == project))
    if projects is None:
        projects = {entry.name for entry in root.iterdir() if entry.is_dir() and not entry.name.startswith(".")}
    if changed is None:
        return True, packages
    reverse, _ = graph_edges(metadata, members)
    for dependency, reader in reads.edges:
        reverse[dependency].add(reader)
    directories = sorted(((Path(p["manifest_path"]).parent.resolve().relative_to(root).as_posix(), p["id"])
                          for p in metadata["packages"] if p["id"] in members and bases.get(p["id"]) is not None),
                         key=lambda item: len(item[0]), reverse=True)
    workspace_files, workspace_prefixes = workspace_inputs(metadata)
    selected, affected, workflows = set(), set(), set()
    for file in changed:
        path = PurePosixPath(file)
        if (not file or path.is_absolute() or ".." in path.parts or file == "Cargo.toml"
                or file in workspace_files - {".github/workflows/ci.yml"} or file.startswith(workspace_prefixes)):
            return True, packages
        if is_documentation(file, reads):
            continue
        if file.startswith(".github/workflows/") or file.startswith(".forgejo/workflows/"):
            stem = path.name
            owner = next((p for p in sorted(projects, key=len, reverse=True) if stem.startswith(p + "-")), OWN_PROJECT)
            workflows.add(owner)
            continue
        if path.parts[0] in projects:
            selected.add(path.parts[0])
        owner = next((key for directory, key in directories if file.startswith(directory + "/")), None)
        if owner is not None:
            affected.add(owner)
        affected |= {reader for target, targets in reads.files.items()
                     if file == target or file.startswith(target.rstrip("/") + "/") for reader in targets}
    pending = list(affected)
    while pending:
        for dependent in reverse[pending.pop()] - affected:
            affected.add(dependent)
            pending.append(dependent)
    selected |= {project_of[key] for key in affected if key in project_of}
    changed_projects = True
    while changed_projects:
        changed_projects = False
        for reader, sources in NON_RUST_READS.items():
            if reader not in selected and selected.intersection(sources):
                selected.add(reader)
                changed_projects = True
    return project in selected | workflows, packages


def is_documentation(file, reads=Reads(set(), {})):
    """Whether a changed file is documentation that no build or test reads."""
    path = PurePosixPath(file)
    suffix = path.suffix.lower()
    if not (suffix in DOC_SUFFIXES or (suffix in DOC_ASSET_SUFFIXES and "docs" in path.parts[:-1])):
        return False
    if SOURCE_DIRECTORIES.intersection(path.parts[:-1]):
        return False
    return not any(file == target or file.startswith(target.rstrip("/") + "/") for target in reads.files)


def macos_content_files(diff):
    """The files of a unified diff whose added or removed lines name Apple targets or frameworks."""
    files, current, in_hunk = set(), None, False
    for line in diff.splitlines():
        if line.startswith("diff --git "):
            current, in_hunk = line.rsplit(" b/", 1)[-1], False
        elif line.startswith("@@"):
            in_hunk = True
        elif in_hunk and current and line.startswith(("+", "-")) and MACOS_CONTENT.search(line[1:]):
            files.add(current)
    return files


def macos_relevant(file, project, metadata, content_files=frozenset()):
    """Whether a changed file can affect a project's macOS jobs, before the gate decides whether it reaches them."""
    workspace_files, workspace_prefixes = workspace_inputs(metadata)
    if (file == "Cargo.toml" or file in workspace_files or file.startswith(workspace_prefixes)
            or file.startswith((".github/workflows/", ".forgejo/workflows/")) or file in content_files):
        return True
    extra = MACOS_PATHS.get(project)
    if extra is not None and extra.search(file):
        return True
    if project in MACOS_NARROW:
        return False
    path = PurePosixPath(file)
    return (path.suffix.lower() in MACOS_SUFFIXES or path.name in MACOS_NAMES or ".xcodeproj" in file
            or any(MACOS_NAMED.search(part) for part in path.parts[:-1])
            or (path.suffix == ".rs" and bool(MACOS_NAMED.search(path.stem))))


def macos(metadata, changed, project, reads=Reads(set(), {}), projects=None, diff=""):
    """Whether a tree project's macOS jobs run: the gate over the changed files that are macOS-relevant.

    `changed` is None for an event that is not a pull request: every macOS job runs.
    """
    if changed is None:
        return True
    content_files = macos_content_files(diff)
    relevant = [file for file in changed if macos_relevant(file, project, metadata, content_files)]
    return gate(metadata, relevant, project, reads, projects)[0]


def _normalise(path):
    """Lexically resolve '..' without following symlinks or requiring existence."""
    parts = []
    for part in path.parts:
        if part == "..":
            if len(parts) > 1:
                parts.pop()
        elif part != ".":
            parts.append(part)
    return parts


def graph_edges(metadata, members):
    """reverse: package -> its dependents; library_readers: library name -> its dependents.

    Resolved IDs (full metadata) handle renamed dependencies, every kind and
    target, and optional features via --all-features. Without a resolve
    (`--no-deps`), declared path dependencies give the same workspace edges.
    """
    names = {p["id"]: p["name"] for p in metadata["packages"]}
    reverse = {key: set() for key in members}
    library_readers = {library: set() for library in LIBRARY_READS.values()}
    if metadata.get("resolve"):
        for node in metadata["resolve"]["nodes"]:
            if node["id"] in members:
                for dependency in node["deps"]:
                    if dependency["pkg"] in members:
                        reverse[dependency["pkg"]].add(node["id"])
                    if names.get(dependency["pkg"]) in library_readers:
                        library_readers[names[dependency["pkg"]]].add(node["id"])
        return reverse, library_readers
    by_directory = {Path(p["manifest_path"]).parent.resolve(): p["id"] for p in metadata["packages"] if p["id"] in members}
    for package in metadata["packages"]:
        if package["id"] not in members:
            continue
        for dependency in package.get("dependencies", []):
            target = by_directory.get(Path(dependency["path"]).resolve()) if dependency.get("path") else None
            if target is not None:
                reverse[target].add(package["id"])
            if dependency["name"] in library_readers:
                library_readers[dependency["name"]].add(package["id"])
    return reverse, library_readers


def workspace_inputs(metadata):
    """(files, prefixes) that every package's build or test run depends on, relative to the workspace root."""
    bases = set(project_roots(metadata).values())
    root = Path(metadata["workspace_root"]).resolve()
    if bases == {root} or root / OWN_PROJECT not in bases:
        return WORKSPACE_FILES, WORKSPACE_PREFIXES
    own = tuple(f"{OWN_PROJECT}/{prefix}" for prefix in OWN_FILES)
    return WORKSPACE_FILES, tuple(p for p in WORKSPACE_PREFIXES if p not in OWN_FILES) + own


def select(metadata, changed, reads=Reads(set(), {})):
    root = Path(metadata["workspace_root"])
    members = set(metadata["workspace_members"])
    packages = {p["id"]: p for p in metadata["packages"] if p["id"] in members}
    try:
        directories = sorted(((Path(p["manifest_path"]).parent.relative_to(root).as_posix(), key)
                              for key, p in packages.items()), key=lambda item: len(item[0]), reverse=True)
    except ValueError:
        # Repository-relative diffs cannot establish ownership outside root.
        return "all"
    bases = {key: base.relative_to(root.resolve()).as_posix() for key, base in project_roots(metadata).items()}
    reverse, library_readers = graph_edges(metadata, members)
    for dependency, reader in reads.edges:
        reverse[dependency].add(reader)
    workspace_files, workspace_prefixes = workspace_inputs(metadata)
    affected = set()
    for file in changed:
        path = PurePosixPath(file)
        if (not file or path.is_absolute() or ".." in path.parts or path.name == "Cargo.toml"
                or file in workspace_files or file.startswith(workspace_prefixes)):
            return "all"
        owner = next((key for directory, key in directories
                      if directory == "." or file.startswith(directory + "/")), None)
        # A project's root package owns its sources and targets, not every
        # repository file beneath it.
        if owner is not None and Path(packages[owner]["manifest_path"]).parent.relative_to(root).as_posix() == bases[owner]:
            base = "" if bases[owner] == "." else bases[owner] + "/"
            sources = {Path(t["src_path"]).relative_to(root).as_posix() for t in packages[owner].get("targets", [])}
            if not file.startswith(base + "src/") and file not in sources:
                owner = None
        if owner is not None:
            # Feature-anchor crates shape every native package's build.
            if packages[owner]["name"].startswith("flotilla-build-features"):
                return "all"
            affected.add(owner)
            continue
        readers = {reader for target, targets in reads.files.items()
                   if file == target or file.startswith(target.rstrip("/") + "/") for reader in targets}
        readers |= library_reads(file, library_readers, bases)
        if readers:
            affected |= readers
        elif path.suffix == ".rs":
            # Rust source outside every package that no literal reaches may
            # still be compiled through a computed path.
            return "all"
        # Anything else (documentation, specifications, scripts and workflows
        # with their own jobs) is not a Rust test input.
    if not affected:
        return "none"
    pending = list(affected)
    while pending:
        for dependent in reverse[pending.pop()] - affected:
            affected.add(dependent)
            pending.append(dependent)
    return " ".join(f"-p {name}" for name in sorted(packages[key]["name"] for key in affected))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("changed_files", type=Path, nargs="?", help="newline-delimited git diff --name-only output")
    parser.add_argument("--metadata", type=Path, help="read previously captured cargo metadata")
    parser.add_argument("--explain", action="store_true", help="print the derived repository read map instead")
    parser.add_argument("--project", help="in the tree, narrow the selection to this project's packages")
    parser.add_argument("--all", action="store_true", help="a project's packages, as an event that is not a pull request "
                        "selects them (needs --project)")
    parser.add_argument("--gate", metavar="PROJECT",
                        help="print selected=true|false and packages=... for this tree project's jobs; "
                             "without changed_files the event is not a pull request and every project runs")
    parser.add_argument("--diff", type=Path, help="with --gate: the unified diff of the changed Rust files, for macos=...")
    parser.add_argument("--macos-all", action="store_true",
                        help="with --gate: run every macOS job (an event that is not a pull request, or the ci:macos label)")
    args = parser.parse_args()
    if args.changed_files is None and not (args.explain or args.gate or args.all):
        parser.error("changed_files is required unless --explain, --gate or --all is given")
    if args.all and not args.project:
        parser.error("--all names a project's packages: give --project")
    if args.metadata:
        metadata = json.loads(args.metadata.read_text())
    elif args.gate or args.all:
        # The gate needs only the workspace's own graph: no registry download.
        metadata = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--no-deps", "--format-version", "1"], text=True))
    else:
        metadata = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--locked", "--all-features", "--format-version", "1"], text=True))
    if args.all and not args.explain and not args.gate:
        print(restrict("all", metadata, args.project))
        return
    reads = scan_reads(metadata)
    if args.gate:
        changed = args.changed_files.read_text().splitlines() if args.changed_files else None
        selected, packages = gate(metadata, changed, args.gate, reads)
        diff = args.diff.read_text(errors="replace") if args.diff else ""
        mac = selected and (args.macos_all or macos(metadata, changed, args.gate, reads, diff=diff))
        print(f"selected={str(selected).lower()}")
        print(f"packages={packages}")
        print(f"macos={str(mac).lower()}")
        return
    if args.explain:
        names = {p["id"]: p["name"] for p in metadata["packages"]}
        for target, readers in sorted(reads.files.items()):
            print(f"{target}: {' '.join(sorted(names[r] for r in readers))}")
        for target, library in sorted(LIBRARY_READS.items()):
            print(f"{target}: dependents of {library}")
        return
    selection = select(metadata, args.changed_files.read_text().splitlines(), reads)
    print(restrict(selection, metadata, args.project) if args.project else selection)


if __name__ == "__main__":
    main()
