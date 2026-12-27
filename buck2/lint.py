#!/usr/bin/env python3
"""rustfmt and Clippy over the tree's first-party crates under Buck (#5004).

    buck2/lint.py fmt [--fix] [PATTERN...]   # rustfmt: check, or with --fix rewrite
    buck2/lint.py clippy [PATTERN...]        # Clippy on every target, warnings refused
    buck2/lint.py graph [PATTERN...]         # what clippy would build; fails if it would link

PATTERN is any Buck target pattern (`//cleat:`, `//jackstay:jackstay-net`)
or `@FILE`, a file of target labels; the default is `//...`.

fmt builds each crate's `<package>-rustfmt[check]` (buck2/defs.bzl), which
fails with rustfmt's diff when a file would change; --fix runs the same rustfmt
over the same roots in the checkout instead. clippy builds
`[clippy.txt]` of every first-party Rust target compatible with the host
(libraries, binaries, tests, examples, benches, build scripts) and fails if
any has a diagnostic, warnings included, printing them; programs that must
fail to compile (`compile-fail`) are left out. Both are ordinary build
actions, so Buck runs only what changed.

graph builds nothing: it counts the compilations clippy's action graph holds
and fails if one of them makes a full library or links a program for the
target platform. Clippy reads only its dependencies' metadata (`rustc check`),
so such an action means a crate's compile-time attributes name a built program
or library: `$(location :a-binary)` in `env`, say, where `$(path_of ...)`
would do (output_path, buck2/defs.bzl; #5257). Proc macros and build scripts
run during the build, so what they need is built and linked, for the host.
"""
import collections
import json
import os
import re
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RUST_RULES = "rust_library|rust_binary|rust_test"


def buck(*args, capture=True):
    return subprocess.run(["buck2", *args], cwd=ROOT, check=True, text=True,
                          stdout=subprocess.PIPE if capture else None).stdout


def expand(patterns):
    """Buck patterns for the arguments: an @FILE becomes the set of its labels."""
    out = []
    for pattern in patterns or ["//..."]:
        if pattern.startswith("@"):
            labels = [line.strip() for line in open(pattern[1:]) if line.strip()]
            out.append("set(%s)" % " ".join(labels))
        else:
            out.append(pattern)
    return out


def configured(kind, patterns):
    """Targets of `kind` under the patterns that are compatible with the host,
    unconfigured, third-party left out."""
    query = "kind('%s', %s) - //third-party/..." % (kind, " + ".join(patterns))
    query += " - attrfilter(labels, 'compile-fail', //...)"
    lines = buck("cquery", query).splitlines()
    return sorted({line.split(" (")[0] for line in lines if line.strip()})


def build(targets):
    """Build `targets` and return {target: [output paths]}, or None on failure."""
    with tempfile.TemporaryDirectory() as tmp:
        args, report = os.path.join(tmp, "targets"), os.path.join(tmp, "report.json")
        open(args, "w").write("\n".join(targets) + "\n")
        status = subprocess.run(["buck2", "build", "--keep-going", f"@{args}", "--build-report", report,
                                 # Its outputs are read here, wherever they come from (buck2/cache.sh remote).
                                 "--materializations", "all"],
                                cwd=ROOT).returncode
        data = json.load(open(report)) if os.path.exists(report) else {}
    outputs = {}
    for target, entry in data.get("results", {}).items():
        for configuration in entry.get("configured", {}).values():
            for files in configuration.get("outputs", {}).values():
                outputs.setdefault(target, []).extend(files)
    return status, outputs


def fix(patterns):
    """Format the crates' sources in place."""
    query = "kind('rustfmt_check', %s)" % " + ".join(expand(patterns))
    crates = json.loads(buck("uquery", query, "--json", "--output-attribute", "^(roots|config)$"))
    status = 0
    for target, attributes in sorted(crates.items()):
        package = target.split("//", 1)[1].split(":")[0]

        def path(source):
            cell, _, name = source.rpartition("//")
            return name.replace(":", "/") if cell else os.path.join(package, source.lstrip(":"))

        config = attributes.get("config")
        for edition, roots in sorted(attributes["roots"].items()):
            status |= subprocess.run(["rustfmt", "--edition", edition,
                                      *(["--config-path", path(config)] if config else []),
                                      *map(path, roots)], cwd=ROOT).returncode
    print(f"lint.py fmt --fix: {len(crates)} crates formatted" + ("" if status == 0 else "; rustfmt failed on some"))
    return status


def fmt(patterns):
    if patterns[:1] == ["--fix"]:
        return fix(patterns[1:])
    targets = [t + "[check]" for t in configured("rustfmt_check", expand(patterns))]
    if not targets:
        print("lint.py fmt: no crates selected")
        return 0
    status, _ = build(targets)
    print(f"lint.py fmt: {len(targets)} crates checked" + ("" if status == 0 else "; rustfmt would change the files above"))
    return status


def clippy(patterns):
    targets = [t + "[clippy.txt]" for t in configured(RUST_RULES, expand(patterns))]
    if not targets:
        print("lint.py clippy: no targets selected")
        return 0
    status, outputs = build(targets)
    dirty = 0
    for target in sorted(outputs):
        for path in outputs[target]:
            path = path if os.path.isabs(path) else os.path.join(ROOT, path)
            text = open(path, encoding="utf-8", errors="replace").read().strip() if os.path.isfile(path) else ""
            if text:
                dirty += 1
                print(f"--- {target}\n{text}\n")
    print(f"lint.py clippy: {len(targets)} targets, {dirty} with diagnostics" + ("" if status == 0 else ", build failed"))
    return 1 if status or dirty else 0


# aquery names an action `(target: `<label> (<platform>#<hash>)`, id: `<n>`)`.
ACTION = re.compile(r"target: `(\S+) \(([^#)]+)")
HOST = "root//buck2/platforms:host"


def built_for_target(actions):
    """The labels, by kind of compilation, that `actions` (aquery's JSON: each
    action's name and attributes) compile for the target platform beyond a check."""
    found = collections.defaultdict(set)
    for name, attributes in actions.items():
        kind = attributes.get("identifier", "")
        if attributes.get("category") != "rustc" or kind.split(" ")[0] in ("check", "diag"):
            continue
        label, platform = ACTION.search(name).groups()
        if platform != HOST:
            found[kind].add(label)
    return found


def graph(patterns):
    targets = [t + "[clippy.txt]" for t in configured(RUST_RULES, expand(patterns))]
    if not targets:
        print("lint.py graph: no targets selected")
        return 0
    with tempfile.NamedTemporaryFile("w", suffix=".txt") as args:
        args.write("\n".join(targets) + "\n")
        args.flush()
        actions = json.loads(buck("aquery", "deps(%Ss)", f"@{args.name}", "--json",
                                  "--output-attribute", "^category$", "--output-attribute", "^identifier$"))
    kinds = collections.Counter(a["identifier"] if a["category"] == "rustc" else "clippy"
                                for a in actions.values() if a.get("category") in ("rustc", "clippy"))
    print(f"lint.py graph: {len(targets)} targets; " + ", ".join(f"{n} {kind}" for kind, n in kinds.most_common()))
    found = built_for_target(actions)
    for kind, labels in sorted(found.items()):
        print(f"built only to be linted against, as `rustc {kind}`: {' '.join(sorted(labels))}")
    return 1 if found else 0


if __name__ == "__main__":
    commands = {"fmt": fmt, "clippy": clippy, "graph": graph}
    if len(sys.argv) < 2 or sys.argv[1] not in commands:
        sys.exit(__doc__)
    sys.exit(commands[sys.argv[1]](sys.argv[2:]))
