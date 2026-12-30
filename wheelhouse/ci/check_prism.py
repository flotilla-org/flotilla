#!/usr/bin/env python3
"""The renderer stays optional: the ordinary C bridge (//wheelhouse:wheelhouse-ffi) reaches no
Prism crate and no wgpu, and the prism-world the overview draws with has no optional feature but
rehearsal, which wheelhouse-ffi's prism feature turns on. Run from the tree's root with buck2 on
PATH. The app with Prism is //wheelhouse:wheelhouse-prism."""
import json
import subprocess
import sys


def uquery(query, *arguments):
    return json.loads(subprocess.run(["buck2", "uquery", "--json", query, *arguments],
                                     check=True, text=True, stdout=subprocess.PIPE).stdout)


leaked = uquery("filter('^root//(prism:|third-party:wgpu|wheelhouse:prism-)', deps(//wheelhouse:wheelhouse-ffi))")
if leaked:
    sys.exit("The ordinary C bridge reaches renderer crates: " + ", ".join(sorted(leaked)))
worlds = uquery("filter('^root//prism:prism-world(--[a-z-]+)?$', deps(//wheelhouse:wheelhouse-ffi--prism))", "--output-attribute", "features")
if len(worlds) != 1:
    sys.exit(f"//wheelhouse:wheelhouse-ffi--prism reaches {sorted(worlds) or 'no prism-world'}: expected one prism-world")
((name, world),) = worlds.items()
if set(world.get("features", [])) - {"default", "rehearsal"}:
    sys.exit(f"{name}, which the overview uses, has optional features: {world['features']}")
print("The renderer is reached only through wheelhouse-ffi's prism feature")
