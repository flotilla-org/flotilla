#!/usr/bin/env python3
"""The renderer stays optional: the ordinary C bridge (//wheelhouse:wheelhouse-ffi) reaches no
Prism crate and no wgpu, and the overview's prism-world has no optional feature. Run from the
tree's root with buck2 on PATH. The app with Prism is //wheelhouse:wheelhouse-prism."""
import json
import subprocess
import sys


def uquery(query, *arguments):
    return json.loads(subprocess.run(["buck2", "uquery", "--json", query, *arguments],
                                     check=True, text=True, stdout=subprocess.PIPE).stdout)


leaked = uquery("filter('^root//(prism:|third-party:wgpu|wheelhouse:prism-)', deps(//wheelhouse:wheelhouse-ffi))")
if leaked:
    sys.exit("The ordinary C bridge reaches renderer crates: " + ", ".join(sorted(leaked)))
(world,) = uquery("//prism:prism-world", "--output-attribute", "features").values()
if set(world.get("features", [])) - {"default"}:
    sys.exit(f"prism-world, which the overview uses, has optional features: {world['features']}")
if not uquery("filter('^root//prism:prism-world$', deps(//wheelhouse:wheelhouse-ffi--prism))"):
    sys.exit("//wheelhouse:wheelhouse-ffi--prism no longer reaches prism-world: this check reads the wrong target")
print("The renderer is reached only through wheelhouse-ffi's prism feature")
