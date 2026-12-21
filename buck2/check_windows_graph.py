#!/usr/bin/env python3
"""Check the Windows build graph for what broke Buck2 on Windows in #4993.

  buck2/check_windows_graph.py

Fails if

- a build script's run would hand cmd.exe a shell script: on Windows the
  prelude writes an sh_binary as a batch file, so a build script run through
  one (as buck2/in-crate.sh once was) fails with "'#' is not recognized";
- jackstay is configured with a Linux feature (backend-linux) on Windows,
  which happens when the generator takes features unified across every
  platform rather than Windows's own.

On Windows it configures the host's graph, as `buck2 build` does there; on
another host, the Windows graph through //buck2/platforms (analysis only:
nothing builds). Needs buck2 on PATH (buck2/fetch-tools.sh).
"""
import json
import os
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

RUNS = 'kind("^_cargo_buildscript_rule$", root//...)'
# What a run executes, and every target of the jackstay package.
QUERY = f"deps({RUNS}) + root//jackstay:"
ATTRIBUTES = r"^(buck\.type|buildscript|actual|exe|features)$"
LINUX_FEATURES = {"backend-linux"}


def windows_graph():
    platform = []
    if os.name != "nt":
        platform = [
            "--target-platforms", "root//buck2/platforms:windows-x86_64",
            "-c", "build.execution_platforms=root//buck2/platforms:windows-exec",
        ]
    out = subprocess.run(
        ["buck2", "cquery", *platform, QUERY, "--output-attribute", ATTRIBUTES],
        cwd=ROOT, capture_output=True, text=True)
    if out.returncode != 0:
        sys.exit(f"buck2 cquery failed:\n{out.stderr}")
    return json.loads(out.stdout)


def program_chain(graph, label):
    """The targets a run's `buildscript` resolves through to the program the
    prelude's runner executes: platform aliases (`actual`), then command
    aliases (`exe`)."""
    chain = []
    while label is not None and label in graph:
        chain.append(label)
        node = graph[label]
        label = node.get("actual") if node["buck.type"] in ("forward", "transition_alias", "alias") else (
            node.get("exe") if node["buck.type"] == "command_alias" else None)
    return chain


def problems(graph):
    found = []
    for label, node in sorted(graph.items()):
        if node["buck.type"] == "_cargo_buildscript_rule":
            for step in program_chain(graph, node.get("buildscript")):
                if graph[step]["buck.type"] == "sh_binary":
                    found.append(f"{label} runs its build script through {step}, an sh_binary: "
                                 "cmd.exe would read the shell script as a batch file")
        if label.startswith("root//jackstay:"):
            linux = LINUX_FEATURES & set(node.get("features") or [])
            if linux:
                found.append(f"{label} has {', '.join(sorted(linux))} on Windows")
    return found


def main():
    graph = windows_graph()
    runs = [label for label, node in graph.items() if node["buck.type"] == "_cargo_buildscript_rule"]
    if not runs:
        sys.exit("check_windows_graph: the Windows graph has no build-script runs; the query is stale")
    found = problems(graph)
    for problem in found:
        print(problem, file=sys.stderr)
    if found:
        return 1
    print(f"Windows graph: {len(runs)} build-script runs, none through a shell script; jackstay has no Linux feature")
    return 0


if __name__ == "__main__":
    sys.exit(main())
