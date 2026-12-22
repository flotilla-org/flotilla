#!/usr/bin/env python3
"""Check Wheelhouse's crates stay free of Zellij and Flotilla crates.

The core, its frontends and the ingress depend on neither: Flotilla reaches
Wheelhouse over the facts stream, not as a library. Rigging's shared leaf
crates (flotilla ADR 0068), such as flotilla-cbor, depend on no project crate
and are allowed.

Reads the tree's dependency graph, buck2/workspace-graph.json
($FLOTILLA_WORKSPACE_GRAPH under Buck: //wheelhouse:independent), which
regenerate.sh writes from `cargo metadata`. It lists normal dependencies, on
every target. The C clients that link the exported ABI are Buck tests of
their own (//wheelhouse:ffi-smoke and the others in checks.bzl).
"""
import json
import os
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SHARED = {"flotilla-cbor"}


def forbidden(graph):
    pending = [key for key, entry in graph.items()
               if entry.get("directory", "").startswith("wheelhouse/crates/")]
    assert pending, "no Wheelhouse crates in the graph"
    reachable = set()
    while pending:
        package = pending.pop()
        if package not in reachable:
            reachable.add(package)
            pending.extend(graph[package]["dependencies"])
    names = {package.split(" ")[0] for package in reachable}
    return sorted(name for name in names
                  if "zellij" in name or (name.startswith("flotilla") and name not in SHARED))


def main():
    path = os.environ.get("FLOTILLA_WORKSPACE_GRAPH") or ROOT.parent / "buck2" / "workspace-graph.json"
    found = forbidden(json.loads(Path(path).read_text()))
    assert not found, found
    print("Wheelhouse's crates have no Zellij or Flotilla dependency.")


if __name__ == "__main__":
    main()
