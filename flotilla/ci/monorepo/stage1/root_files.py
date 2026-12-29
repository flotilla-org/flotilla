"""The files the tree root needs: one toolchain, one Cargo configuration, nextest, .gitignore.

Each is folded from the projects' own copies, which are then removed: rustup
and Cargo read the nearest file from the working directory upward, so a
project copy left behind would override the root's in that directory.
"""

from __future__ import annotations

from pathlib import Path

import tomlkit


def _union(values):
    seen = []
    for value in values:
        if value not in seen:
            seen.append(value)
    return seen


def toolchain(tree: Path, projects: list[str]) -> None:
    files = [tree / name / "rust-toolchain.toml" for name in projects if (tree / name / "rust-toolchain.toml").exists()]
    if not files:
        raise SystemExit("no project pins a toolchain")
    tables = [tomlkit.parse(path.read_text())["toolchain"].unwrap() for path in files]
    channels = {table["channel"] for table in tables}
    if len(channels) != 1:
        raise SystemExit(f"projects pin different toolchains: {sorted(channels)}; align them before the merge")
    unknown = {key for table in tables for key in table} - {"channel", "profile", "components", "targets"}
    if unknown:
        raise SystemExit(f"unhandled rust-toolchain.toml keys: {sorted(unknown)}")
    document = tomlkit.document()
    document.add(tomlkit.comment("The one compiler pin of the tree (#4791). Projects that had none build on it too."))
    table = tomlkit.table()
    table["channel"] = channels.pop()
    table["profile"] = "minimal"
    table["components"] = _union(c for t in tables for c in t.get("components", []))
    targets = _union(c for t in tables for c in t.get("targets", []))
    if targets:
        table["targets"] = targets
    document["toolchain"] = table
    (tree / "rust-toolchain.toml").write_text(tomlkit.dumps(document))
    for path in files:
        path.unlink()


def cargo_config(tree: Path, projects: list[str]) -> None:
    """Union each project's .cargo/config.toml; a key two projects set differently is refused."""
    merged = tomlkit.document()
    merged.add(tomlkit.comment("Cargo configuration for the whole tree, folded from the projects' own (#4791)."))
    found = False
    for name in projects:
        path = tree / name / ".cargo" / "config.toml"
        if not path.exists():
            continue
        found = True
        document = tomlkit.parse(path.read_text())
        for section, table in document.items():
            target = merged.setdefault(section, tomlkit.table())
            for key, value in table.items():
                if key in target and target[key].unwrap() != value.unwrap():
                    raise SystemExit(f".cargo/config.toml: {section}.{key} differs between projects ({name})")
                target[key] = value
        path.unlink()
        if not any(path.parent.iterdir()):
            path.parent.rmdir()
    if found:
        (tree / ".cargo").mkdir(exist_ok=True)
        (tree / ".cargo" / "config.toml").write_text(tomlkit.dumps(merged))


def nextest(tree: Path, projects: list[str]) -> None:
    """nextest reads only the workspace root's .config/nextest.toml."""
    files = [tree / name / ".config" / "nextest.toml" for name in projects
             if (tree / name / ".config" / "nextest.toml").exists()]
    if len(files) > 1:
        raise SystemExit(f"more than one nextest.toml: {files}")
    if files:
        (tree / ".config").mkdir(exist_ok=True)
        files[0].rename(tree / ".config" / "nextest.toml")
        if not any(files[0].parent.iterdir()):
            files[0].parent.rmdir()


GITIGNORE = """\
# The tree's one Cargo target directory. Each project's own .gitignore still
# covers its other build outputs.
/target/
"""


def write(tree: Path, projects: list[str]) -> None:
    toolchain(tree, projects)
    cargo_config(tree, projects)
    nextest(tree, projects)
    (tree / ".gitignore").write_text(GITIGNORE)
