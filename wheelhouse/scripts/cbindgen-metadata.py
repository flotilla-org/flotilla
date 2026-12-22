#!/usr/bin/env python3
"""Write the `cargo metadata` cbindgen reads, from buck2/workspace-graph.json.

    cbindgen-metadata.py GRAPH OUT

cbindgen runs `cargo metadata` itself unless given --metadata. Of it, cbindgen
reads only each package's name, version and library source, to find the
crates `[parse] include` names; the dependency edges come from Cargo.lock.
The workspace members' directories are in the tree's graph export, so the
header is generated without Cargo (#5004).
"""
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def main(graph_path, out_path):
    graph = json.loads(Path(graph_path).read_text())
    packages = []
    for key, entry in sorted(graph.items()):
        if "directory" not in entry:
            continue
        name, version = key.split(" ")
        directory = ROOT / entry["directory"]
        lib = directory / "src" / "lib.rs"
        packages.append({
            "name": name,
            "version": version,
            "id": f"path+file://{directory}#{name}@{version}",
            "source": None,
            "dependencies": [],
            "targets": [{"name": name.replace("-", "_"), "kind": ["lib"], "src_path": str(lib)}] if lib.exists() else [],
            "features": {},
            "manifest_path": str(directory / "Cargo.toml"),
        })
    metadata = {"packages": packages, "version": 1, "workspace_root": str(ROOT)}
    Path(out_path).write_text(json.dumps(metadata))


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    main(*sys.argv[1:])
