#!/usr/bin/env python3
"""rustfmt and Clippy over the tree's first-party crates under Buck (#5004).

    buck2/lint.py fmt [PATTERN...]      # `cargo fmt --check`
    buck2/lint.py clippy [PATTERN...]   # `cargo clippy --all-targets -- -D warnings`

PATTERN is any Buck target pattern (`//cleat/...`, `//jackstay:jackstay-net`)
or `@FILE`, a file of target labels; the default is `//...`. A package name selects all of its targets and its
feature variants (`cleat` gives `//cleat:cleat`, `//cleat:cleat--no-vt`, their
tests, binaries and examples).

fmt builds each crate's `<package>-rustfmt[check]` (buck2/defs.bzl), which
fails with rustfmt's diff when a file would change. clippy builds
`[clippy.txt]` of every first-party Rust target compatible with the host
(libraries, binaries, tests, examples, benches, build scripts) and fails if
any has a diagnostic, warnings included, printing them; programs that must
fail to compile (`compile-fail`) are left out. Both are ordinary build
actions, so Buck runs only what changed.
"""
import json
import os
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RUST_RULES = "rust_library|rust_binary|rust_test"


def buck(*args, capture=True):
    return subprocess.run(["buck2", *args], cwd=ROOT, check=True, text=True,
                          stdout=subprocess.PIPE if capture else None).stdout


def expand(patterns):
    """Buck patterns for the arguments: package names become their targets."""
    out = []
    graph = None
    for pattern in patterns or ["//..."]:
        if pattern.startswith("@"):
            labels = [line.strip() for line in open(pattern[1:]) if line.strip()]
            out.append("set(%s)" % " ".join(labels))
            continue
        if pattern.startswith(("//", "root//")):
            out.append(pattern)
            continue
        if graph is None:
            graph = json.load(open(os.path.join(ROOT, "buck2", "workspace-graph.json")))
        found = [v["directory"] for k, v in graph.items() if k.split(" ")[0] == pattern and "directory" in v]
        if not found:
            sys.exit(f"lint.py: no package {pattern}")
        project = found[0].split("/")[0]
        out.append(f'filter("^root//{project}:{pattern}(--[a-z0-9-]+)?(-(unittest|bin-.*|test-.*|example-.*|bench-.*|build-script-build|rustfmt))?$", //{project}:)')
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
        status = subprocess.run(["buck2", "build", "--keep-going", f"@{args}", "--build-report", report],
                                cwd=ROOT).returncode
        data = json.load(open(report)) if os.path.exists(report) else {}
    outputs = {}
    for target, entry in data.get("results", {}).items():
        for configuration in entry.get("configured", {}).values():
            for files in configuration.get("outputs", {}).values():
                outputs.setdefault(target, []).extend(files)
    return status, outputs


def fmt(patterns):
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


if __name__ == "__main__":
    if len(sys.argv) < 2 or sys.argv[1] not in ("fmt", "clippy"):
        sys.exit(__doc__)
    sys.exit({"fmt": fmt, "clippy": clippy}[sys.argv[1]](sys.argv[2:]))
